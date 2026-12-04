//! Model providers: the transport abstraction the runner speaks.
//!
//! A [`Provider`] is one chat-completions round trip. Adapters own their own transport
//! details (endpoints, auth, retries); the kernel never sees any of it. Secret *resolution*
//! stays consumer-side, adapters receive a ready key, never a vault reference, so the
//! framework carries no platform coupling.
//!
//! # Two rules every adapter here obeys
//!
//! **A key is never printable.** Adapters hold their credential as a
//! [`SecretString`](crate::secret::SecretString), which has no `Display` and whose `Debug`
//! is a fixed redaction marker. A `#[derive(Debug)]` on an adapter, or on anything holding
//! one, therefore cannot leak it into a log, a span, or a panic message.
//!
//! **A reply says what actually served it.** [`ChatReply`] carries the provider id and the
//! model the endpoint reported, not the model that was requested. Those differ more often
//! than they look like they should: a fallback chain moves to another vendor entirely, a
//! gateway silently remaps a deprecated id, a pool answers from whichever deployment was
//! warm. The run record is the oracle for "what ran"; configuration is not.

pub mod anthropic;
pub mod azure;
pub mod cache;
pub mod fallback;
pub mod gemini;
pub mod known;
pub mod openai;
pub mod rate_limit;
pub mod retry;

use async_trait::async_trait;
use serde_json::Value;
use thiserror::Error;

/// The `async_trait` attribute macro, re-exported beside [`Provider`] so an adapter can be
/// written with `#[polarstrike_agentic::provider::provider_async_trait]` and no direct
/// `async-trait` dependency, the same convention as
/// [`tool_async_trait`](crate::tool::tool_async_trait).
pub use async_trait::async_trait as provider_async_trait;

/// Why no HTTP client could be built when the application installed no TLS crypto provider.
#[cfg(all(feature = "client", not(feature = "tls-ring")))]
pub(crate) const NO_TLS_PROVIDER: &str = "no TLS crypto provider is installed: enable this \
    crate's `tls-ring` feature, or install one at startup with \
    `rustls::crypto::CryptoProvider::install_default` before building a provider";

/// Builds every adapter's HTTP client, so all of them fail the same way.
///
/// Building a client is fallible and the adapters' constructors return `Self`, so the failure
/// is kept and reported by the first call instead of panicking in the caller's process. It also
/// checks for a TLS crypto provider first: without the `tls-ring` feature none ships with this
/// crate, and reqwest panics when it builds a client and the application installed none.
#[cfg(feature = "client")]
pub(crate) trait BuildHttpClient {
    /// The client, or why it could not be built.
    fn build_http_client(self) -> Result<reqwest::Client, String>;
}

#[cfg(feature = "client")]
impl BuildHttpClient for reqwest::ClientBuilder {
    fn build_http_client(self) -> Result<reqwest::Client, String> {
        #[cfg(not(feature = "tls-ring"))]
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            return Err(NO_TLS_PROVIDER.to_string());
        }
        self.build().map_err(|why| why.to_string())
    }
}

use crate::message::{Message, Role};
use crate::secret::scrub;
use crate::session::ModelReply;
use crate::step::Attribution;

/// How much of an upstream error body is kept for diagnosis. Enough for a real message
/// (`model not found`, `context length exceeded`), short of an echoed request payload.
///
/// Paired with [`SCRUB_INPUT_CAP`]: that cap bounds what is *read*, this one bounds what
/// is *kept*, and scrubbing happens between the two.
const ERROR_BODY_CAP: usize = 300;

/// How many raw bytes of an upstream error body are read at all, before scrubbing.
///
/// The ordering `read ≤ SCRUB_INPUT_CAP` → `scrub` → `keep ≤ ERROR_BODY_CAP` is
/// load-bearing at both ends. Scrub-before-keep: a credential straddling the 300-char
/// display cap would be cut into a short fragment the scrubber no longer recognises, so
/// scrubbing must see it whole. Read-cap-before-scrub: `text()` would buffer an
/// attacker-sized body in full and `scrub` allocates a second buffer of the same size, so
/// a multi-gigabyte error page cost twice its size in resident memory for 300 kept
/// characters. Cutting the raw read here cannot revive the straddling problem: scrub
/// rewrites token by token, so the first [`ERROR_BODY_CAP`] characters of its output are
/// decided entirely by input that sits three orders of magnitude before this boundary,
/// whatever is severed at the cut can never reach the kept excerpt.
const SCRUB_INPUT_CAP: usize = 64 * 1024;

/// Where a provider that supports explicit prompt caching should place its breakpoints.
///
/// An agentic loop is the shape prompt caching exists for: every round resends the same
/// system prompt, the same tool catalogue, and a transcript that only ever grows at the
/// end. Without a breakpoint that whole prefix is re-read, and re-billed, on every
/// round, so the *n*th round of a run pays for the first *n−1* rounds again.
///
/// This is a request to the adapter, not a guarantee. Providers that cache automatically
/// (OpenAI) ignore it and report their hits anyway; providers with no cache at all ignore
/// it entirely. Nothing here changes what the model is *sent*, only what the provider is
/// permitted to reuse, so a cached round and an uncached one produce the same prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptCache {
    /// Emit no cache markers. Automatic provider-side caching still applies.
    #[default]
    Off,
    /// Mark the end of the system prompt, the largest prefix that is stable for the
    /// whole run, and the one worth caching in almost every loop.
    System,
    /// Mark the system prompt *and* the end of the transcript so far, so each round can
    /// re-read every round before it. The higher-yield setting for a long tool-using run,
    /// at the cost of a cache write per round.
    ///
    /// Worth measuring rather than assuming: a write costs more than a plain prompt token,
    /// so a short run can pay more than it saves. [`Usage::cache_hit_percent`](crate::step::Usage::cache_hit_percent) is the
    /// figure to check.
    SystemAndTranscript,
}

impl PromptCache {
    /// Whether any breakpoint is emitted at all.
    #[must_use]
    pub const fn is_on(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Whether the transcript, and not only the system prompt, gets a breakpoint.
    #[must_use]
    pub const fn marks_transcript(self) -> bool {
        matches!(self, Self::SystemAndTranscript)
    }
}

/// Render a transcript for the OpenAI-compatible wire, expanding any message that carries
/// attachments into the content-parts array that wire uses for them.
///
/// Text-only messages serialize through their own `Serialize` exactly as before, so the
/// overwhelmingly common case is byte-identical to what this crate has always sent, the
/// parts form appears only for the messages that need it.
pub(crate) fn openai_messages(messages: &[Message]) -> Vec<serde_json::Value> {
    messages
        .iter()
        .map(|message| {
            if message.attachments.is_empty() {
                return serde_json::json!(message);
            }
            let mut parts = Vec::with_capacity(message.attachments.len() + 1);
            if !message.content.is_empty() {
                parts.push(serde_json::json!({ "type": "text", "text": message.content }));
            }
            for attachment in &message.attachments {
                // This wire takes both inline and remote images through one `image_url`
                // field: inline bytes ride as a data: URL.
                let url = match &attachment.source {
                    crate::message::AttachmentSource::Base64(data) => {
                        format!("data:{};base64,{}", attachment.media_type, data)
                    }
                    crate::message::AttachmentSource::Url(url) => url.clone(),
                };
                parts.push(serde_json::json!({
                    "type": "image_url",
                    "image_url": { "url": url },
                }));
            }
            serde_json::json!({ "role": message.role, "content": parts })
        })
        .collect()
}

/// The largest a single attachment may be on the wire, encoded.
///
/// Chosen below the smallest per-image limit the major providers publish, so an over-cap
/// attachment is refused here with a message naming the cap rather than as an opaque 400
/// after the bytes have already been uploaded. Bounding it is the same discipline every
/// other input in this crate gets: an unbounded request body is a spend and latency hazard
/// exactly like an unbounded response.
pub const MAX_ATTACHMENT_BYTES: usize = 5 * 1024 * 1024;

/// Refuse a transcript this crate must not send.
///
/// Two refusals, both fail-closed and both BEFORE any network call:
///
/// 1. **No attachment on a [`Role::System`] message.** The system role is the one tier the
///    crate treats as fully trusted, and an attachment is by definition content it cannot
///    fence or scan. Letting the two meet would put unscannable material into the trusted
///    tier, the precise inversion of the provenance model, and it would do so silently.
/// 2. **No attachment over [`MAX_ATTACHMENT_BYTES`].**
///
/// The reason text never includes attachment bytes: these errors are logged.
pub(crate) fn check_attachments(messages: &[Message]) -> Result<(), ProviderError> {
    for message in messages {
        if message.attachments.is_empty() {
            continue;
        }
        if message.role == Role::System {
            return Err(ProviderError::UnsupportedInput {
                reason: "an attachment cannot ride on a system message: the system role is the \
                     trusted tier, and an attachment cannot be fenced or scanned"
                    .to_string(),
            });
        }
        for attachment in &message.attachments {
            let len = attachment.wire_len();
            if len > MAX_ATTACHMENT_BYTES {
                return Err(ProviderError::UnsupportedInput {
                    reason: format!(
                        "attachment of {len} bytes exceeds the {MAX_ATTACHMENT_BYTES}-byte cap"
                    ),
                });
            }
            if media_type_defect(&attachment.media_type).is_some() {
                return Err(ProviderError::UnsupportedInput {
                    reason: "attachment media type must look like `type/subtype` and carry no \
                         control characters"
                        .to_string(),
                });
            }
        }
    }
    Ok(())
}

/// Why a media type is unusable, or `None` when it is fine.
///
/// Shape-checked rather than allow-listed: the set of usable types is the provider's to
/// decide and changes without us, but a value carrying a control character or no subtype is
/// wrong on any wire, and it is the kind of value that ends up interpolated somewhere it
/// should not be.
fn media_type_defect(media_type: &str) -> Option<&'static str> {
    if media_type.is_empty() || media_type.len() > 128 {
        return Some("empty or too long");
    }
    let mut parts = media_type.split('/');
    let (Some(kind), Some(subtype), None) = (parts.next(), parts.next(), parts.next()) else {
        return Some("not `type/subtype`");
    };
    if kind.is_empty() || subtype.is_empty() {
        return Some("empty type or subtype");
    }
    if media_type
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Some("control or whitespace character");
    }
    None
}

/// Merge `extra` into `body`, recursing into objects so a nested config block is extended
/// rather than replaced.
///
/// `extra` wins on every leaf it names and leaves everything else untouched, so
/// `{"generationConfig": {"thinkingConfig": {…}}}` adds to a `generationConfig` the adapter
/// already built instead of erasing the `temperature` inside it. A non-object `extra` is
/// ignored: there is no meaningful merge of a scalar into a request body, and silently
/// replacing the whole body would be a spectacular way to lose a transcript.
pub(crate) fn merge_params(body: &mut Value, extra: &Value) {
    let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) else {
        return;
    };
    for (key, value) in extra {
        match (body.get_mut(key), value) {
            (Some(existing @ Value::Object(_)), Value::Object(_)) => {
                merge_params(existing, value);
            }
            _ => {
                body.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Apply the two request fields every adapter handles identically: the optional
/// temperature, and the caller's vendor-specific overrides.
///
/// Called last, after the adapter has built its own body, so
/// [`ChatParams::provider_params`] wins over everything the adapter set, which is what
/// makes it an escape hatch rather than a suggestion. Temperature is written only when the
/// caller chose one, so `None` sends no key at all rather than a value the endpoint may
/// reject.
///
/// Wires that nest their sampling parameters (Gemini) place temperature themselves and call
/// this only for the merge.
pub(crate) fn finalize_body(body: &mut Value, params: &ChatParams) {
    if let Some(temperature) = params.temperature {
        body["temperature"] = serde_json::json!(temperature);
    }
    if let Some(extra) = &params.provider_params {
        merge_params(body, extra);
    }
}

/// Parameters for one chat call.
///
/// `#[non_exhaustive]`: models keep growing knobs, reasoning effort, thinking budgets,
/// server-side tools, and every one of them would otherwise be a breaking change here.
/// Build with [`new`](ChatParams::new) and the `with_*` chain. For a knob this struct does
/// not name at all, see [`with_provider_params`](ChatParams::with_provider_params), which
/// is the seam that keeps a new vendor parameter from requiring a new adapter.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ChatParams {
    /// The model identifier the provider should run.
    pub model: String,
    /// Sampling temperature, or `None` to send none at all and take the endpoint's default.
    ///
    /// Optional because "omit this field" is a real requirement, not an edge case: reasoning
    /// models reject a temperature they did not ask for, and a value the caller never chose
    /// is not a neutral default when the endpoint treats its presence as meaningful.
    pub temperature: Option<f64>,
    /// Optional hard cap on completion tokens (`None` = provider default).
    ///
    /// This bounds **one completion**. It is not a session budget, for that, see
    /// [`Bounds::max_total_tokens`](crate::bounds::Bounds::max_total_tokens), which bounds
    /// the cumulative spend of a whole loop.
    pub max_tokens: Option<u64>,
    /// Where the provider may place prompt-cache breakpoints. Defaults to
    /// [`PromptCache::Off`].
    pub prompt_cache: PromptCache,
    /// Vendor-specific request fields, merged into the request body verbatim.
    ///
    /// See [`with_provider_params`](ChatParams::with_provider_params).
    pub provider_params: Option<Value>,
}

impl ChatParams {
    /// Params with a conservative low temperature suited to analytical work.
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            temperature: Some(0.1),
            max_tokens: None,
            prompt_cache: PromptCache::Off,
            provider_params: None,
        }
    }

    /// Send no temperature at all, taking whatever the endpoint defaults to.
    ///
    /// Needed because a reasoning model generally refuses a temperature rather than
    /// ignoring it, and until this existed there was no way to leave the field out, the
    /// only escape was a hand-written adapter.
    ///
    /// ```
    /// use polarstrike_agentic::provider::ChatParams;
    ///
    /// let params = ChatParams::new("a-reasoning-model").without_temperature();
    /// assert_eq!(params.temperature, None);
    /// ```
    #[must_use]
    pub fn without_temperature(mut self) -> Self {
        self.temperature = None;
        self
    }

    /// Merge vendor-specific fields into the request body.
    ///
    /// The escape hatch, and deliberately a blunt one. Providers ship knobs faster than any
    /// abstraction can name them, reasoning effort, thinking budgets, `top_p`,
    /// `max_completion_tokens`, safety settings, server-side tools, and without a seam,
    /// reaching one means forking an adapter of a thousand-odd lines and re-deriving its
    /// SSE handling, byte caps, error scrubbing and lenient usage coercion. That is a bad
    /// trade for one JSON field.
    ///
    /// Merged **last**, so it wins over what the adapter built, and merged *recursively*,
    /// so a nested config block is extended rather than replaced:
    ///
    /// ```
    /// use polarstrike_agentic::provider::ChatParams;
    /// use serde_json::json;
    ///
    /// let params = ChatParams::new("claude-opus-5")
    ///     .without_temperature()
    ///     .with_provider_params(json!({ "thinking": { "type": "adaptive" } }));
    /// assert!(params.provider_params.is_some());
    /// ```
    ///
    /// Two things it is not. It is not a place for model output, these fields are trusted
    /// and unscrubbed, and routing anything the model produced into them hands the model
    /// control of your request. And it is not checked: a key that collides with one the
    /// adapter sets will override it, including `model` and `messages`, so a wrong key here
    /// fails at the endpoint rather than at compile time.
    #[must_use]
    pub fn with_provider_params(mut self, params: Value) -> Self {
        self.provider_params = Some(params);
        self
    }

    /// Ask the provider to cache the reusable prefix of this call.
    ///
    /// ```
    /// use polarstrike_agentic::provider::{ChatParams, PromptCache};
    ///
    /// let params = ChatParams::new("claude-opus-5").with_prompt_cache(PromptCache::System);
    /// assert!(params.prompt_cache.is_on());
    /// ```
    #[must_use]
    pub fn with_prompt_cache(mut self, prompt_cache: PromptCache) -> Self {
        self.prompt_cache = prompt_cache;
        self
    }

    /// Set the sampling temperature.
    #[must_use]
    pub fn with_temperature(mut self, temperature: f64) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Cap the completion length for each individual call.
    #[must_use]
    pub fn with_max_tokens(mut self, max_tokens: u64) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }
}

/// One model reply, its token accounting, and what actually served it.
///
/// `#[non_exhaustive]`: a reply is *produced*, by an adapter, or by a test double through
/// [`new`](ChatReply::new) + [`with_usage`](ChatReply::with_usage) +
/// [`served_by`](ChatReply::served_by) + [`from_cache`](ChatReply::from_cache), and read by
/// field. Construction already flows through that builder chain (every field has a step), so
/// closing the literal costs nothing, and new reply metadata can land without breaking every
/// `Provider` adapter outside this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChatReply {
    /// The assistant message content, verbatim.
    pub content: String,
    /// Prompt tokens as reported by the provider (0 when genuinely unreported). A count
    /// reported in the wrong JSON type, number-as-string, float, is coerced rather than
    /// zeroed, because these counts feed the session's spend ceilings and a silent 0
    /// would disable them.
    pub prompt_tokens: u64,
    /// Completion tokens as reported by the provider (0 when genuinely unreported); the
    /// same coercion note as [`ChatReply::prompt_tokens`] applies.
    pub completion_tokens: u64,
    /// The model the endpoint reported serving, falling back to the requested id when the
    /// endpoint reports none. **Not** the configured model, see the module docs.
    pub model: String,
    /// The [`Provider::id`] of the adapter that served this reply. A decorator
    /// (fallback, cache, retry, rate limit) reports the *inner* adapter that actually ran,
    /// never itself.
    pub provider: String,
    /// Whether this reply came from a [`ResponseCache`](cache::ResponseCache) rather than
    /// from the endpoint.
    ///
    /// Load-bearing, not informational: the token counts on a cache hit are the *original*
    /// call's, and the session enforces hard token and cost ceilings
    /// ([`Bounds::max_total_tokens`](crate::bounds::Bounds::max_total_tokens)). Counting
    /// them as spend would let a fully-cached run exhaust a budget it never consumed,
    /// inverting the cache's whole purpose. Cached tokens are reported separately, in
    /// [`Usage::cached_tokens`](crate::step::Usage::cached_tokens), and never gated.
    pub served_from_cache: bool,
    /// Prompt tokens the provider served from its **own** prompt cache, reported beside
    /// [`prompt_tokens`](ChatReply::prompt_tokens) rather than within it.
    ///
    /// The opposite of [`served_from_cache`](ChatReply::served_from_cache) in the way that
    /// decides billing: this call really was made and really was charged, only at the
    /// cache rate. It is gated against the session's ceilings accordingly.
    pub cache_read_tokens: u64,
    /// Prompt tokens the provider wrote **into** its prompt cache on this call, charged,
    /// commonly at a premium over an ordinary prompt token.
    pub cache_write_tokens: u64,
}

impl ChatReply {
    /// A reply with no usage and no attribution, fill them in with
    /// [`with_usage`](ChatReply::with_usage) and [`served_by`](ChatReply::served_by).
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            prompt_tokens: 0,
            completion_tokens: 0,
            model: String::new(),
            provider: String::new(),
            served_from_cache: false,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        }
    }

    /// Mark this reply as served from a cache rather than from the endpoint.
    #[must_use]
    pub fn from_cache(mut self) -> Self {
        self.served_from_cache = true;
        self
    }

    /// Record the token counts the endpoint reported.
    #[must_use]
    pub fn with_usage(mut self, prompt_tokens: u64, completion_tokens: u64) -> Self {
        self.prompt_tokens = prompt_tokens;
        self.completion_tokens = completion_tokens;
        self
    }

    /// Record the prompt-cache traffic the endpoint reported: tokens read from its cache,
    /// and tokens written to it.
    ///
    /// These sit *beside* [`with_usage`](ChatReply::with_usage)'s counts, never inside
    /// them, providers report cached prompt tokens outside their ordinary input count,
    /// and an adapter that folds them together bills the discount at the full rate.
    #[must_use]
    pub fn with_cache_tokens(mut self, read_tokens: u64, write_tokens: u64) -> Self {
        self.cache_read_tokens = read_tokens;
        self.cache_write_tokens = write_tokens;
        self
    }

    /// Record which provider and model actually served this reply.
    #[must_use]
    pub fn served_by(mut self, provider: impl Into<String>, model: impl Into<String>) -> Self {
        self.provider = provider.into();
        self.model = model.into();
        self
    }

    /// The attribution to stamp onto the session's step records.
    #[must_use]
    pub fn attribution(&self) -> Attribution {
        Attribution::new(self.model.clone(), self.provider.clone())
    }
}

impl<'a> From<&'a ChatReply> for ModelReply<'a> {
    fn from(reply: &'a ChatReply) -> Self {
        let model_reply =
            ModelReply::new(&reply.content, reply.prompt_tokens, reply.completion_tokens)
                .with_attribution(reply.attribution())
                .with_cache_tokens(reply.cache_read_tokens, reply.cache_write_tokens);
        if reply.served_from_cache {
            model_reply.served_from_cache()
        } else {
            model_reply
        }
    }
}

/// Provider failures. Transport and status problems are retryable at the adapter's
/// discretion; a malformed body is not.
///
/// Response bodies carried here are **scrubbed and bounded**
/// ([`crate::secret::scrub`], 300 characters). Endpoints echo request
/// material, including the credential that failed, back in error payloads, and consumers
/// log these errors, so an unfiltered body is a credential-disclosure path. The excerpt is
/// kept rather than dropped because the operator genuinely needs the upstream reason.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ProviderError {
    /// The request never completed (connect, DNS, timeout).
    #[error("provider transport error: {0}")]
    Transport(String),
    /// The endpoint answered with a non-success status.
    #[error("provider returned status {status}: {body}")]
    Status {
        /// The HTTP status code.
        status: u16,
        /// A scrubbed, bounded excerpt of the response body.
        body: String,
    },
    /// The endpoint rate-limited the request (HTTP 429). `retry_after` carries the server's
    /// advertised delay when present, so a retry layer can honor it instead of guessing.
    #[error("provider rate-limited (retry after {retry_after:?})")]
    RateLimited {
        /// The server-advertised delay before retrying, when provided (`Retry-After`).
        retry_after: Option<std::time::Duration>,
        /// A scrubbed, bounded excerpt of the response body.
        body: String,
    },
    /// The response body did not match the expected shape.
    #[error("provider response was malformed")]
    Malformed,
    /// The endpoint answered successfully and produced no usable text, and the body says why.
    ///
    /// Distinct from [`Malformed`](Self::Malformed), and the distinction is the operator's
    /// next move. A Gemini `SAFETY` block, an Azure `content_filter`, and an Anthropic
    /// `stop_reason: max_tokens` with nothing emitted are all *exactly* the shape the vendor
    /// documents, the vendor is stating a refusal, not sending a broken body. Reported as
    /// malformed they read as a parser bug or a broken gateway, and the three real fixes
    /// (rephrase, adjust the safety settings, raise the token budget) all look like "file a
    /// bug" instead.
    ///
    /// Not retryable: the reason is a property of the request, so the same call gets the same
    /// refusal.
    #[error("provider produced no content: {reason}")]
    NoContent {
        /// The vendor's own reason, as `field=value` when the body states one.
        reason: String,
    },
    /// The request could not be sent as constructed, a refusal by this crate, before any
    /// network call, because sending it would violate a stated guarantee.
    #[error("provider request refused: {reason}")]
    UnsupportedInput {
        /// What was wrong, in terms the caller can act on. Never echoes attachment bytes.
        reason: String,
    },
}

impl ProviderError {
    /// Whether retrying this failure could plausibly succeed.
    ///
    /// Transport faults and 5xx/408/409 statuses are transient; rate limiting is transient
    /// *with a delay*. A 4xx that is not one of those is a request the endpoint will refuse
    /// identically forever, retrying it burns budget and hides the real error.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_) | Self::RateLimited { .. } => true,
            Self::Status { status, .. } => is_retryable_status(*status),
            // A refusal by this crate is deterministic: the same transcript will be
            // refused identically forever, so retrying it only burns budget. `NoContent` is
            // the endpoint's own refusal and is deterministic for the same reason, a safety
            // block or a content filter answers the same request the same way, and a
            // `max_tokens` truncation will truncate again at the same budget.
            Self::Malformed | Self::UnsupportedInput { .. } | Self::NoContent { .. } => false,
        }
    }

    /// Whether this failure says something about the **endpoint** rather than about the
    /// request that was sent to it.
    ///
    /// Not the same question as [`is_retryable`](Self::is_retryable), which asks whether
    /// sending the same request again could succeed. `Malformed` answers *no* there and
    /// *yes* here: a provider returning garbage is a provider worth avoiding, even though
    /// re-asking it will not help.
    ///
    /// A fallback chain cools a provider that fails, so every later request prefers a
    /// sibling. That is right for an endpoint that is down, throttled, misconfigured or
    /// returning nonsense. It is wrong for a refusal the endpoint was correct to give: a
    /// content filter, a safety block, a `max_tokens` truncation, or an input this crate
    /// declined to send are all properties of **that one request**, identical on the next
    /// one, and no evidence at all that the endpoint is unwell. Cooling for them degrades
    /// routing for every unrelated call that follows.
    ///
    /// `UnsupportedInput` is the clearest case: this crate raises it *before* the call, so
    /// the endpoint never answered and cooling it punishes a provider that was never asked.
    ///
    /// A `Status` counts as a fault whatever the code. A 401, 403 or 404 is this endpoint's
    /// own misconfiguration, and preferring a sibling is exactly right. A 400 is the
    /// request, and cooling for it is harmless: either every provider in the chain rejects
    /// it identically, in which case all of them cool and the order is unchanged, or one
    /// accepts what another refused, which is precisely the preference a chain exists to
    /// express.
    #[must_use]
    pub fn indicates_endpoint_fault(&self) -> bool {
        // Exhaustive, with no wildcard: a new variant must be classified here deliberately
        // rather than inheriting whichever answer happened to be the fallback arm.
        match self {
            Self::Transport(_)
            | Self::RateLimited { .. }
            | Self::Status { .. }
            | Self::Malformed => true,
            Self::UnsupportedInput { .. } | Self::NoContent { .. } => false,
        }
    }

    /// The server-advertised retry delay, when the failure carried one.
    #[must_use]
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        match self {
            Self::RateLimited { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

/// Whether an HTTP status could plausibly succeed later: 408 request timeout, 409 conflict,
/// 429, and every 5xx.
///
/// This is the **classifier** behind [`ProviderError::is_retryable`]. It is deliberately
/// broader than [`crate::provider::retry::RETRYABLE_STATUSES`],
/// the list [`RetryProvider`](crate::provider::retry::RetryProvider) actually spends attempts
/// on: "might succeed" and "worth the budget" are different questions, and the permanent 5xx
/// (501, 505) answer yes to the first and no to the second. Both are public; a consumer
/// writing its own backoff picks the one matching its question.
#[must_use]
pub fn is_retryable_status(status: u16) -> bool {
    status == 408 || status == 409 || status == 429 || (500..600).contains(&status)
}

/// A chat-completions transport.
#[async_trait]
pub trait Provider: Send + Sync {
    /// A short, stable identifier for this adapter, recorded as
    /// [`ChatReply::provider`] so a run says which transport served it.
    ///
    /// Adapters in this crate return their vendor slug (`openai`, `anthropic`, `gemini`,
    /// `azure_openai`). The default is `"unknown"` so an external implementation still
    /// compiles, an unattributed run is honestly *labelled* unattributed rather than
    /// silently mislabelled.
    fn id(&self) -> &str {
        "unknown"
    }

    /// One chat round trip over `messages`.
    ///
    /// # Errors
    ///
    /// A [`ProviderError`] for a transport fault, a non-success status, rate limiting, or
    /// a response that did not match the expected shape.
    async fn chat(
        &self,
        params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError>;

    /// The model ids the endpoint advertises. Defaults to empty, many local or proxy
    /// endpoints expose no listing, and that must not be an error.
    ///
    /// # Errors
    ///
    /// A [`ProviderError`] when the endpoint has a listing and it could not be read.
    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        Ok(Vec::new())
    }

    /// One STREAMED chat round trip: `on_delta` fires per content chunk (live UX) and
    /// the complete reply returns at the end, the loop always parses complete replies;
    /// streaming is presentation. The default calls [`Provider::chat`] and fires the
    /// callback once with the whole reply, so every provider is streamable; adapters
    /// with true incremental transports override it.
    ///
    /// # Errors
    ///
    /// The same failures as [`Provider::chat`].
    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        let reply = self.chat(params, messages).await?;
        on_delta(&reply.content);
        Ok(reply)
    }

    /// The names of the provider-native functions this adapter will advertise on the wire,
    /// or empty when it advertises none. Defaults to empty, so an external implementation
    /// still compiles and is treated as not-native.
    ///
    /// This exists so a **misconfiguration can be detected instead of run**. Native mode is
    /// two independent switches, `AgenticBuilder::native_tools()` suppresses the
    /// JSON-in-text protocol block, and the adapter's own
    /// `with_native_tools(native_toolset(..))` puts the functions on the request. That second
    /// one is inherent on each concrete adapter, **not** a method on this trait, and
    /// flipping only the first produces a run where
    /// the model is told about the tools in *neither* channel: no catalog in the prompt, no
    /// functions on the request. Nothing errors. The model simply cannot know a tool exists
    /// or how to conclude, and the run burns its rounds and stops.
    ///
    /// Names rather than the specs themselves: what the builder needs to compare is the
    /// advertised *set* against the registry's dispatch set, and names are the part both
    /// sides agree on regardless of each vendor's spec shape.
    fn native_tool_names(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The function names inside a set of native tool specs, in the order given.
///
/// The specs a caller hands an adapter are in the OpenAI function shape
/// (`{"type":"function","function":{"name":…}}`) because that is what
/// [`ToolRegistry::native_specs`](crate::tool::ToolRegistry::native_specs) and
/// [`conclude_function_spec`](crate::provider::openai::conclude_function_spec) build, and
/// each adapter converts on its way to the wire. Gemini's declarations and a hand-written
/// spec both put the name at the top level, so read either position rather than assuming
/// which side of the conversion a spec came from. A spec with no readable name is skipped:
/// the point of this is to compare two sets, and inventing an entry for something
/// unnameable would report a mismatch that is really a parse failure.
pub(crate) fn native_spec_names(specs: &[serde_json::Value]) -> Vec<String> {
    specs
        .iter()
        .filter_map(|spec| {
            spec.get("function")
                .and_then(|function| function.get("name"))
                .or_else(|| spec.get("name"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

/// Fold parsed `(tool-name, input)` calls into the kernel's one JSON action shape, shared by
/// the native tool-calling adapters (OpenAI, Anthropic, …): a `conclude` anywhere wins
/// outright; a single call becomes `{"action":"tool",…}`; several become the
/// `{"action":"tools",…}` batch. `None` when there are no calls (plain content passes through).
pub(crate) fn calls_to_action(parsed: Vec<(String, serde_json::Value)>) -> Option<String> {
    use serde_json::json;
    if parsed.is_empty() {
        return None;
    }
    if let Some((_, arguments)) = parsed.iter().find(|(name, _)| name == "conclude") {
        let mut object = json!({ "action": "conclude" });
        if let (Some(target), Some(source)) = (object.as_object_mut(), arguments.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
        return Some(object.to_string());
    }
    if parsed.len() == 1 {
        // `map`, not `expect("length checked")`, see the twin in `protocol.rs`. An empty
        // iterator here would already have returned above; this makes that fact structural
        // rather than something a future edit to the guard can invalidate.
        return parsed.into_iter().next().map(|(name, arguments)| {
            json!({ "action": "tool", "tool": name, "input": arguments }).to_string()
        });
    }
    let calls: Vec<serde_json::Value> = parsed
        .into_iter()
        .map(|(name, arguments)| json!({ "tool": name, "input": arguments }))
        .collect();
    Some(json!({ "action": "tools", "calls": calls }).to_string())
}

/// Read a provider-reported token count leniently: a proper JSON integer, a float (at
/// least one llama.cpp server build sends `120000.0`), or a number-as-string (several
/// proxy gateways send `"120000"`) all count. Shared by every adapter's usage parsing,
/// streamed and plain.
///
/// The distinction this preserves: **absent means unreported and stays 0**, the session
/// treats a zero-usage round honestly and the round/wall-clock ceilings still bound the
/// run, but **present-in-the-wrong-type means reported**, and zeroing it would silently
/// disable the spend ceilings (`max_total_tokens`, `max_cost_micros`) on exactly the
/// loose OpenAI-compatible backends this crate targets. A fractional count truncates
/// toward zero; a negative clamps to 0 rather than coercing to a magnitude the endpoint
/// never reported; an uncoercible value degrades to 0 like an absent one.
pub(crate) fn lenient_token_count(value: Option<&serde_json::Value>) -> u64 {
    let Some(value) = value else { return 0 };
    if let Some(count) = value.as_u64() {
        return count;
    }
    if let Some(count) = value.as_f64() {
        // An `as` cast from f64 saturates at u64::MAX, and the session accumulates with
        // saturating adds, an absurd reported count stops the spend gate early rather
        // than wrapping past it.
        return if count >= 0.0 { count as u64 } else { 0 };
    }
    value
        .as_str()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// Build a [`ProviderError::NoContent`] for a 200 that carried no usable text, naming the
/// vendor's own reason when the body states one.
///
/// The pointers are tried in order, so a caller lists the most specific first: Gemini's
/// prompt-level `blockReason` explains more than the candidate's `finishReason`.
pub(crate) fn no_content(value: &Value, reasons: &[(&str, &str)]) -> ProviderError {
    for (field, pointer) in reasons {
        if let Some(stated) = value.pointer(pointer).and_then(Value::as_str) {
            return ProviderError::NoContent {
                reason: format!("{field}={}", stated_reason(stated)),
            };
        }
    }
    // No stated reason means this is indistinguishable from a body that is simply broken,
    // and it is reported as one. `NoContent` exists to CARRY a vendor's explanation, not to
    // soften `Malformed`, a first cut that returned it unconditionally turned genuinely
    // malformed bodies (`content: 42`, `choices` as an object, `message: null`) into
    // "produced no content", which is the same loss of diagnosis in the other direction.
    ProviderError::Malformed
}

/// One stated reason, bounded and scrubbed before it becomes an error message.
///
/// Most of these are vendor enums, `SAFETY`, `content_filter`, `max_tokens`, and pass
/// through untouched. One is not: OpenAI's `message.refusal` is free text the **model**
/// wrote, so it arrives with a length nobody upstream bounds and can repeat back anything the
/// prompt contained, a pasted credential included. It travels the same path every other body
/// string in this module does, scrub first, then cap, for the same reason stated at
/// [`SCRUB_INPUT_CAP`]: a credential straddling the cap would otherwise survive as a partial
/// token, and a partial key is a disclosure.
fn stated_reason(stated: &str) -> String {
    scrub(stated).chars().take(ERROR_BODY_CAP).collect()
}

/// Build a [`ProviderError::Transport`] from a transport-layer failure, scrubbed and bounded
/// exactly the way an error *body* is by [`error_from_response`].
///
/// Every adapter previously wrote `ProviderError::Transport(error.to_string())` directly,
/// twelve sites, none of them scrubbed, in a crate whose whole error-body path exists to keep
/// credentials out of logs. A transport error is not obviously credential-bearing, which is
/// precisely why it was missed: `reqwest`'s `Display` includes the request URL, and a
/// caller-supplied `base_url` for a gateway may carry a key in its query string or userinfo.
/// The asymmetry was the bug, one rule, one home, applied to both paths.
pub(crate) fn transport_error(error: &dyn std::fmt::Display) -> ProviderError {
    // Scrub BEFORE bounding, for the same reason as the body path: a credential straddling
    // the cap would otherwise survive as a partial token, and a partial key is a disclosure.
    ProviderError::Transport(
        scrub(&error.to_string())
            .chars()
            .take(ERROR_BODY_CAP)
            .collect(),
    )
}

/// Read at most `max_bytes` of a response body, then stop pulling from the socket. A
/// transport fault mid-read keeps whatever already arrived, the callers of this helper
/// are salvaging a diagnostic from a response that is already a failure, so a dead body
/// must degrade to a shorter excerpt, never to a second error.
pub(crate) async fn read_body_prefix(mut response: reqwest::Response, max_bytes: usize) -> Vec<u8> {
    let mut body: Vec<u8> = Vec::new();
    while body.len() < max_bytes {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let room = max_bytes - body.len();
                body.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if chunk.len() > room {
                    break;
                }
            }
            // `None` is a complete body; `Err` is a body that died mid-read. Both mean
            // what arrived is all there is to keep.
            Ok(None) | Err(_) => break,
        }
    }
    body
}

/// Read a success-response body whole and parse it as JSON, refusing the read as
/// [`ProviderError::Malformed`] once more than `max_bytes` arrive (adapters pass
/// [`MAX_RESPONSE_BYTES`]; tests pass something small enough to exercise for real).
///
/// Every adapter's non-streaming path routes through here, the streamed path gets the
/// same bound inside [`stream_sse`], so both response shapes are byte-capped at the one
/// seam they share instead of each adapter carrying an unbounded `response.json()`. The
/// running count is the enforcement: `Content-Length` is advisory at best and absent
/// under chunked encoding, so no header is consulted. A body that dies mid-read is a
/// transport fault, exactly as it is on the streamed path.
pub(crate) async fn read_json_body(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<serde_json::Value, ProviderError> {
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| transport_error(&error))?
    {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            // Malformed, not Transport: Transport is retryable, and retrying an endpoint
            // that just answered with a flood re-downloads the flood.
            return Err(ProviderError::Malformed);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| ProviderError::Malformed)
}

/// Map a non-success HTTP response to a [`ProviderError`], capturing a numeric `Retry-After`
/// (seconds) on HTTP 429 as [`ProviderError::RateLimited`] so a retry layer can honor the
/// server's advertised delay instead of guessing. Shared by every adapter. Headers are read
/// before the body is consumed.
pub(crate) async fn error_from_response(response: reqwest::Response) -> ProviderError {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.trim().parse::<u64>().ok())
        .map(std::time::Duration::from_secs);
    // Bound the RAW read first, see SCRUB_INPUT_CAP for why the two caps are ordered the
    // way they are. A cut that severs a multibyte character leaves one U+FFFD at the very
    // end of 64 KiB, far past anything the display cap keeps.
    let raw_bytes = read_body_prefix(response, SCRUB_INPUT_CAP).await;
    let raw = String::from_utf8_lossy(&raw_bytes);
    // Scrub BEFORE the display bound: a credential straddling the cap would otherwise
    // survive as a partial token, and a partial key is still a disclosure.
    let body: String = scrub(&raw).chars().take(ERROR_BODY_CAP).collect();
    if status == 429 {
        ProviderError::RateLimited { retry_after, body }
    } else {
        ProviderError::Status { status, body }
    }
}

/// The most bytes a single model response, streamed or not, may occupy before the read is
/// abandoned as [`ProviderError::Malformed`].
///
/// The bound exists because both response paths otherwise grow without limit on input the
/// *server* controls: the SSE buffer accumulates chunks and the JSON path reads the whole
/// body, so a broken or hostile endpoint that streams forever converts one chat call into
/// unbounded memory growth in the host process. 32 MiB is far above any real completion
/// (a 128k-token reply is under 1 MiB) while still being a bound a supervisor can reason
/// about. Classified `Malformed`, not `Transport`, deliberately: `Transport` is retryable,
/// and retrying an endpoint that just proved it streams without end re-downloads the flood.
pub(crate) const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Drive an SSE response into a [`ChatReply`], shared by every streaming adapter. It
/// **byte-buffers** the network chunks and decodes each COMPLETE line, so a multibyte UTF-8
/// character split across two chunk reads is never corrupted into `U+FFFD` (decoding per raw
/// chunk, as a naive loop does, would mangle it). `parse_line` extracts a text delta and
/// folds token usage `(prompt, completion)` from one SSE line.
///
/// `max_bytes` bounds the total bytes accepted from the response (adapters pass
/// [`MAX_RESPONSE_BYTES`]; tests pass something small enough to exercise for real). The
/// line scan is amortized O(total): a cursor remembers how far the buffer has already been
/// searched, and completed lines are drained once per network chunk rather than once per
/// line. The previous shape, re-scanning from index 0 and `drain(..=newline)` per line,
/// was quadratic on exactly the input an adversarial endpoint would send (many tiny lines,
/// or one endless line).
/// What a streamed body reports besides its text.
///
/// The refusal is carried for the same reason [`no_content`] exists: an empty stream is a
/// refusal, and a refusal has to name itself. Before this, the SSE parsers kept only the
/// token counts, so a content-filtered stream could answer nothing but `Malformed`, which
/// tells an operator their body was broken when the vendor had in fact stated exactly why it
/// declined. The non-streamed door reported that reason; the streamed one lost it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct StreamTally {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// `"<field>=<value>"`, the shape [`no_content`] produces, or `None` if the stream never
    /// stated one. Recorded whenever the vendor names a stop reason, not only for refusals:
    /// a stream that ends normally having produced nothing is `finish_reason=stop`, which is
    /// what the non-streamed parser reports for the identical body.
    pub refusal: Option<String>,
    /// Prompt-cache traffic, as the non-streamed doors already report it.
    ///
    /// Every wire states this on a streamed reply and no streamed door read it, so a
    /// cached run reported the same spend as an uncached one on the exact path where the
    /// difference is largest. The three non-streamed doors disagreed with their own
    /// streamed twins about the same response.
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl StreamTally {
    /// Record a stop reason if `pointer` states one. First writer wins: a vendor that names
    /// a prompt-level block before a candidate-level one is describing the earlier and more
    /// explanatory event, and a later frame must not overwrite it.
    pub(crate) fn note_refusal(&mut self, value: &Value, field: &str, pointer: &str) {
        if self.refusal.is_none()
            && let Some(stated) = value.pointer(pointer).and_then(Value::as_str)
        {
            self.refusal = Some(format!("{field}={}", stated_reason(stated)));
        }
    }
}

pub(crate) async fn stream_sse(
    mut response: reqwest::Response,
    max_bytes: usize,
    parse_line: impl Fn(&str, &mut StreamTally) -> Option<String>,
    on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
) -> Result<ChatReply, ProviderError> {
    let mut buffer: Vec<u8> = Vec::new();
    // Everything in `buffer[..searched]` is known newline-free, so each arriving chunk is
    // scanned exactly once however the lines fall across chunk boundaries.
    let mut searched = 0usize;
    let mut received = 0usize;
    let mut content = String::new();
    let mut usage = StreamTally::default();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| transport_error(&error))?
    {
        received = received.saturating_add(chunk.len());
        if received > max_bytes {
            // `content` only ever holds bytes that arrived, so this one check bounds the
            // parsed accumulation too.
            return Err(ProviderError::Malformed);
        }
        buffer.extend_from_slice(&chunk);
        let mut consumed = 0usize;
        while let Some(offset) = buffer[searched..].iter().position(|&b| b == b'\n') {
            let newline = searched + offset;
            let line = &buffer[consumed..=newline];
            if let Some(delta) = parse_line(String::from_utf8_lossy(line).trim(), &mut usage) {
                on_delta(&delta);
                content.push_str(&delta);
            }
            consumed = newline + 1;
            searched = newline + 1;
        }
        buffer.drain(..consumed);
        // What remains was searched to its end and holds no newline.
        searched = buffer.len();
    }
    // A trailing line without a newline still counts.
    if !buffer.is_empty()
        && let Some(delta) = parse_line(String::from_utf8_lossy(&buffer).trim(), &mut usage)
    {
        on_delta(&delta);
        content.push_str(&delta);
    }
    // Attribution is stamped by the calling adapter, which knows which transport ran.
    // The two doors have to agree. `parse_chat_response` refuses a reply with no content --
    // it is not an empty answer, it is a response that produced nothing -- and this one
    // returned `Ok("")` for the same condition. The streamed side was the lenient one, and
    // leniency here is not harmless: an empty assistant turn reaches the session, fails to
    // parse as an action, and spends a repair round, where the other door fails honestly and
    // non-retryably on the first.
    //
    // And it names the reason when the stream stated one, which is the other half of the two
    // doors agreeing: `parse_chat_response` reports `finish_reason=content_filter`, so a
    // stream carrying the same field must not flatten it to "the body was broken". The SSE
    // parsers used to keep only content and usage, and this comment used to explain that
    // absence rather than fix it.
    if content.is_empty() {
        return Err(match usage.refusal {
            Some(reason) => ProviderError::NoContent { reason },
            None => ProviderError::Malformed,
        });
    }
    Ok(ChatReply::new(content)
        .with_usage(usage.prompt_tokens, usage.completion_tokens)
        .with_cache_tokens(usage.cache_read_tokens, usage.cache_write_tokens))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::secret::REDACTION;
    use crate::testing::{MockResponse, MockServer};

    #[test]
    fn the_memory_bounds_are_pinned_to_absolute_numbers() {
        // These are not style constants; each one is the ceiling on how much attacker-sized
        // material the process will hold or forward. Every test that exercised them derived
        // its input FROM them, `vec![b'x'; MAX_RESPONSE_BYTES + 1024]`, `"a".repeat(
        // SCRUB_INPUT_CAP + 16 * 1024)`, so multiplying a cap by a hundred grew the fixture
        // with it and the suite stayed green. The bound moved and nothing measured it.
        //
        // Pinned to literals so raising one is a decision that shows up in a diff, with the
        // consequence written next to it. If you are changing a number here, that is the
        // review, say why in the commit.

        // 32 MiB, held in memory per in-flight response and multiplied by concurrency. This
        // is the defence against a hostile or broken endpoint exhausting the host.
        assert_eq!(MAX_RESPONSE_BYTES, 32 * 1024 * 1024);

        // 64 KiB. How much of an error body is read before scrubbing, a credential past
        // this point is never seen, so raising it costs memory and lowering it costs
        // coverage of the thing scrubbing exists to catch.
        assert_eq!(SCRUB_INPUT_CAP, 64 * 1024);

        // 300 characters of an upstream error kept for the operator to read. This one ends
        // up in logs, so it is a disclosure surface as well as a size.
        assert_eq!(ERROR_BODY_CAP, 300);

        // 5 MiB per attachment, decoded in memory. A caller can attach several to one
        // message, so this multiplies - and unlike the ceilings above it is `pub`, so it is
        // also a documented promise about what a consumer may send.
        assert_eq!(MAX_ATTACHMENT_BYTES, 5 * 1024 * 1024);
    }

    #[test]
    fn a_transport_failure_is_scrubbed_the_same_way_an_error_body_is() {
        // `transport_error` exists because twelve adapter sites used to build
        // `ProviderError::Transport(error.to_string())` raw, and `reqwest`'s `Display`
        // includes the request URL, so a caller-supplied `base_url` carrying a key in its
        // userinfo or query string walked straight into a logged error. That asymmetry is
        // documented on the function at length.
        //
        // Nothing tested it. Deleting the `scrub` here and running the entire suite failed
        // no test at all, while the error-BODY path beside it failed five. A fix explained
        // this carefully, with nothing holding it, is the same shape as the bug it fixed.
        let leaky = "error sending request for url \
                     (https://user:sk-live-abcdef0123456789ABCDEF@gateway.example.com/v1/chat)";
        let ProviderError::Transport(message) = transport_error(&leaky) else {
            panic!("transport_error must build a Transport variant");
        };
        assert!(
            !message.contains("sk-live-abcdef0123456789ABCDEF"),
            "the credential survived into a loggable error: {message}"
        );
        assert!(
            message.contains(REDACTION),
            "and it must be visibly redacted rather than silently dropped: {message}"
        );
        // The diagnostic itself has to survive, or scrubbing has traded one unusable error
        // for another.
        assert!(
            message.contains("error sending request"),
            "the reason must remain readable: {message}"
        );
    }

    #[test]
    fn chat_params_default_to_a_low_temperature_and_no_completion_cap() {
        // Analytical work wants near-deterministic sampling, and an unset cap means the
        // provider's own default, a cap invented here would silently truncate replies
        // on a model whose real ceiling is far higher.
        let base = ChatParams::new("gpt-4o");
        assert_eq!(base.temperature, Some(0.1));
        assert_eq!(base.max_tokens, None);

        let tuned = ChatParams::new("gpt-4o")
            .with_temperature(0.7)
            .with_max_tokens(4096);
        assert_eq!(tuned.temperature, Some(0.7));
        assert_eq!(tuned.max_tokens, Some(4096));
        // The builders change one field each and leave the model identity alone.
        assert_eq!(tuned.model, base.model);
        assert_ne!(tuned, base);
    }

    #[tokio::test]
    async fn an_injected_http_client_is_the_one_that_actually_makes_the_call() {
        // Storing the client without using it would pass any test that merely checks the
        // builder returns Self, so the proof has to be behavioural, and deterministic,
        // not a race. The injected client refuses plaintext (`https_only`); the mock server
        // speaks http. So the call can only succeed if the adapter ignored the client it
        // was given, and can only fail if the client is genuinely the one making requests.
        let server = MockServer::start(vec![MockResponse::json(
            r#"{"choices":[{"message":{"content":"served"}}]}"#,
        )])
        .await;
        let https_only = reqwest::Client::builder()
            .https_only(true)
            .build()
            .expect("a plaintext-refusing client builds");

        let injected =
            openai::OpenAiCompat::new(server.base_url(), None).with_http_client(https_only);
        let error = injected
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .expect_err("the injected client refuses http, so this must not succeed");
        assert!(
            matches!(error, ProviderError::Transport(_)),
            "expected the injected client to refuse the scheme, got {error:?}"
        );

        // Control: the same endpoint answers fine through the adapter's own client, so the
        // failure above is the injection and not a broken fixture.
        let default = openai::OpenAiCompat::new(server.base_url(), None);
        let reply = default
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .expect("the default client still reaches the same server");
        assert_eq!(reply.content, "served");
    }

    /// A key travels in a header, never in the URL, never in the body.
    ///
    /// [`scrub`](crate::secret::scrub)'s own docs call this the **primary** defense and
    /// itself the backstop: "adapters never put a key where it can be echoed in the first
    /// place, this catches what the endpoint sends back." Nothing tested the primary half.
    ///
    /// It matters more than it sounds. A key in a query string reaches places a header never
    /// does: proxy access logs, and, the case this crate actually hit, the request URL that
    /// `reqwest` embeds in its own error `Display`, which consumers log. Scrubbing catches
    /// that on the way out; keeping the key out of the URL means there is nothing to catch.
    ///
    /// Each case asserts the key **is** in a header before asserting it is absent elsewhere.
    /// Without that, an adapter which failed to send the credential at all would pass this
    /// test while being broken in the other direction.
    #[tokio::test]
    async fn a_credential_travels_in_a_header_and_never_in_the_url_or_body() {
        use crate::embedding::{Embedder, OpenAiCompatEmbeddings};
        use crate::testing::{MockResponse, MockServer};

        const KEY: &str = "sk-live-URLCHECK-4b8e2f1a9c7d";

        fn check(name: &str, server: &MockServer) {
            let request = server.first_request();
            assert!(
                request.headers.iter().any(|(_, v)| v.contains(KEY)),
                "{name} did not send the credential at all, every assertion below would                  be vacuous: {:?}",
                request.headers
            );
            assert!(
                !request.path.contains(KEY),
                "{name} put the credential in the request target: {}",
                request.path
            );
            assert!(
                !request.body.contains(KEY),
                "{name} put the credential in the request body: {}",
                request.body
            );
        }

        let turns = vec![Message::user("hello")];
        let params = ChatParams::new("m");
        let reply = || MockResponse::json(r#"{"choices":[{"message":{"content":"hi"}}]}"#);

        let server = MockServer::with(reply()).await;
        let _ =
            crate::provider::openai::OpenAiCompat::new(server.base_url(), Some(KEY.to_string()))
                .chat(&params, &turns)
                .await;
        check("OpenAiCompat", &server);

        let server = MockServer::with(reply()).await;
        let _ = crate::provider::anthropic::AnthropicNative::new(server.base_url(), KEY)
            .chat(&params, &turns)
            .await;
        check("AnthropicNative", &server);

        let server = MockServer::with(reply()).await;
        let _ = crate::provider::azure::AzureOpenAi::new(server.base_url(), "deployment", KEY)
            .chat(&params, &turns)
            .await;
        check("AzureOpenAi", &server);

        let server = MockServer::with(reply()).await;
        let _ = crate::provider::gemini::GeminiNative::with_base_url(server.base_url(), KEY)
            .chat(&params, &turns)
            .await;
        check("GeminiNative", &server);

        let server = MockServer::with(MockResponse::json(
            r#"{"data":[{"index":0,"embedding":[0.5]}]}"#,
        ))
        .await;
        let _ = OpenAiCompatEmbeddings::new(server.base_url(), Some(KEY.to_string()), "embed")
            .embed(&["alpha".to_string()])
            .await;
        check("OpenAiCompatEmbeddings", &server);
    }

    /// Prompt caching survives a full round trip: breakpoints go out, cache tokens come back.
    ///
    /// The unit tests cover `apply_cache_breakpoints` and `message_cache_usage` separately.
    /// Neither would notice if a request builder stopped calling the first, or a response
    /// path stopped calling the second, and the second failing silently is the expensive
    /// direction: a cached run whose reads are never counted under-reports its prompt spend,
    /// so the token ceiling stops bounding exactly the runs that consume the most.
    #[tokio::test]
    async fn prompt_caching_survives_a_full_round_trip() {
        use crate::testing::{MockResponse, MockServer};

        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"text","text":"hi"}],
                "usage":{"input_tokens":30,"output_tokens":12,
                         "cache_read_input_tokens":20000,
                         "cache_creation_input_tokens":512}}"#,
        ))
        .await;
        let reply = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .chat(
                &ChatParams::new("m").with_prompt_cache(PromptCache::SystemAndTranscript),
                &[Message::system("contract"), Message::user("go")],
            )
            .await
            .expect("the mock replies");

        // Out: the breakpoints actually rode on the request.
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/system/0/cache_control/type"),
            Some(&serde_json::json!("ephemeral")),
            "the system prompt carried no breakpoint: {body}"
        );
        assert_eq!(
            body.pointer("/messages/0/content/0/cache_control/type"),
            Some(&serde_json::json!("ephemeral")),
            "the transcript carried no breakpoint: {body}"
        );

        // Back: the cache counts became gated spend, reported BESIDE the prompt count rather
        // than folded into it.
        assert_eq!(reply.prompt_tokens, 30);
        assert_eq!(reply.cache_read_tokens, 20_000);
        assert_eq!(reply.cache_write_tokens, 512);

        // And crossing into the session, that traffic is spend, not a free response-cache
        // hit, so a long cached run still meets its ceiling.
        let crossed = ModelReply::from(&reply);
        assert!(!crossed.served_from_cache);
        assert_eq!(crossed.cache_read_tokens, 20_000);
    }

    /// Every wire's cache traffic arrives BESIDE the prompt count, never inside it.
    ///
    /// `cost_micros_cached` sums the three counts, which is only correct if no adapter leaves
    /// the cached tokens folded into `prompt_tokens`, one that did would bill them at the
    /// full rate and then again at the cache rate. The invariant is what makes one `Pricing`
    /// usable across every provider, and it is stated in that method's own documentation.
    ///
    /// It was checked on one adapter. The three wires report the split three different ways,
    /// Anthropic states the cache counts *outside* `input_tokens`, OpenAI nests them under
    /// `prompt_tokens_details`, Gemini nests them as `cachedContentTokenCount`, so the
    /// adapter that had to *subtract* and did not was invisible: it reported no cache traffic
    /// at all, which satisfies every assertion that only ever looks at one wire.
    ///
    /// So the same round is written for each wire, and each has to reach the same three
    /// numbers. A thousand tokens of input, nine hundred of them served from cache.
    #[test]
    fn every_wire_reports_cache_traffic_beside_the_prompt_count_not_inside_it() {
        const INPUT: u64 = 1_000;
        const CACHED: u64 = 900;

        let bodies: [(&str, ChatReply); 3] = [
            (
                // Reported OUTSIDE `input_tokens`: 100 fresh + 900 cached = 1000 in.
                "AnthropicNative",
                crate::provider::anthropic::parse_messages_response(&serde_json::json!({
                    "content": [{"type": "text", "text": "hi"}],
                    "usage": {
                        "input_tokens": 100,
                        "output_tokens": 5,
                        "cache_read_input_tokens": 900,
                    },
                }))
                .expect("a text block is present"),
            ),
            (
                // Nested INSIDE `prompt_tokens`, so the adapter has to subtract.
                // `AzureOpenAi` parses with this same function and is covered by it.
                "OpenAiCompat / AzureOpenAi",
                crate::provider::openai::parse_chat_response(&serde_json::json!({
                    "choices": [{"message": {"content": "hi"}}],
                    "usage": {
                        "prompt_tokens": 1_000,
                        "completion_tokens": 5,
                        "prompt_tokens_details": {"cached_tokens": 900},
                    },
                }))
                .expect("a body with content"),
            ),
            (
                // Nested the same way under a different name.
                "GeminiNative",
                crate::provider::gemini::parse_generate_response(&serde_json::json!({
                    "candidates": [{"content": {"parts": [{"text": "hi"}]}}],
                    "usageMetadata": {
                        "promptTokenCount": 1_000,
                        "cachedContentTokenCount": 900,
                        "candidatesTokenCount": 5,
                        "totalTokenCount": 1_005,
                    },
                }))
                .expect("a candidate with text"),
            ),
        ];

        for (name, reply) in bodies {
            assert_eq!(
                reply.cache_read_tokens, CACHED,
                "{name} did not report the cache read the wire stated"
            );
            assert_eq!(
                reply
                    .prompt_tokens
                    .saturating_add(reply.cache_read_tokens)
                    .saturating_add(reply.cache_write_tokens),
                INPUT,
                "{name}: prompt + cache must be the input the wire reported, or \
                 `cost_micros_cached` double-counts the cached half"
            );
            assert_eq!(
                reply.prompt_tokens,
                INPUT - CACHED,
                "{name} left the cached tokens folded into the full-rate count"
            );
            assert_eq!(reply.completion_tokens, 5, "{name}");
        }
    }

    /// A native tool call comes back normalized into the kernel's one action shape.
    ///
    /// Each wire signals a tool call differently, `tool_calls` on OpenAI, a `tool_use`
    /// content block on Anthropic, a `functionCall` part on Gemini, and each adapter has a
    /// normalizer with its own tests. None proved the adapter *calls* it on a real response.
    ///
    /// Unapplied, native tool mode stops working quietly: the reply carries no text, the
    /// protocol sees nothing parseable, and the run burns repairs and stops. The model asked
    /// to use a tool and the framework simply did not hear it.
    #[tokio::test]
    async fn a_native_tool_call_is_normalized_into_the_action_shape() {
        use crate::testing::{MockResponse, MockServer};

        let specs = vec![serde_json::json!({
            "type": "function",
            "function": { "name": "lookup", "description": "d", "parameters": {"type":"object"} }
        })];
        let params = ChatParams::new("m");
        let turns = [Message::user("hi")];

        // OpenAI: content is null, the call rides in `tool_calls`.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":null,"tool_calls":[
                {"function":{"name":"lookup","arguments":"{\"q\":\"x\"}"}}]}}]}"#,
        ))
        .await;
        let reply = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .with_native_tools(specs.clone())
            .chat(&params, &turns)
            .await
            .expect("the mock replies");
        let action: serde_json::Value =
            serde_json::from_str(&reply.content).expect("normalized into JSON");
        assert_eq!(
            action.get("tool"),
            Some(&serde_json::json!("lookup")),
            "openai: the native call was not normalized: {}",
            reply.content
        );

        // Anthropic: a `tool_use` content block.
        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"tool_use","name":"lookup","input":{"q":"x"}}],
                "usage":{"input_tokens":1,"output_tokens":1}}"#,
        ))
        .await;
        let reply = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .with_native_tools(specs.clone())
            .chat(&params, &turns)
            .await
            .expect("the mock replies");
        let action: serde_json::Value =
            serde_json::from_str(&reply.content).expect("normalized into JSON");
        assert_eq!(
            action.get("tool"),
            Some(&serde_json::json!("lookup")),
            "anthropic: {}",
            reply.content
        );

        // Gemini: a `functionCall` part.
        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[
                {"functionCall":{"name":"lookup","args":{"q":"x"}}}]}}]}"#,
        ))
        .await;
        let reply = crate::provider::gemini::GeminiNative::with_base_url(server.base_url(), "k")
            .with_native_tools(specs)
            .chat(&params, &turns)
            .await
            .expect("the mock replies");
        let action: serde_json::Value =
            serde_json::from_str(&reply.content).expect("normalized into JSON");
        assert_eq!(
            action.get("tool"),
            Some(&serde_json::json!("lookup")),
            "gemini: {}",
            reply.content
        );
    }

    /// A wrong-typed token count is still counted, through the whole adapter.
    ///
    /// `lenient_token_count` has helper tests; nothing proved an adapter routes its usage
    /// through it. The claim it exists for names the consequence: "a gateway that stringifies
    /// token counts must not silently zero the spend gate." Several proxies stringify and at
    /// least one llama.cpp build sends floats.
    ///
    /// Zero is the dangerous answer, not a wrong one. `max_total_tokens` and
    /// `max_cost_micros` gate on these numbers, so an adapter that reported 0 would leave a
    /// run unbounded while every ceiling read as untouched, and nothing would look broken.
    #[tokio::test]
    async fn a_stringified_token_count_still_reaches_the_spend_gate() {
        use crate::testing::{MockResponse, MockServer};

        let params = ChatParams::new("m");
        let turns = [Message::user("hi")];

        // OpenAI-compatible: counts as strings and floats, the two shapes seen in the wild.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"hi"}}],
                "usage":{"prompt_tokens":"120","completion_tokens":34.0}}"#,
        ))
        .await;
        let reply = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .chat(&params, &turns)
            .await
            .expect("the mock replies");
        assert_eq!(
            (reply.prompt_tokens, reply.completion_tokens),
            (120, 34),
            "openai: a stringified count zeroed the spend gate"
        );

        // Azure shares that parser but has its own response path.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"hi"}}],
                "usage":{"prompt_tokens":"120","completion_tokens":34.0}}"#,
        ))
        .await;
        let reply = crate::provider::azure::AzureOpenAi::new(server.base_url(), "dep", "k")
            .chat(&params, &turns)
            .await
            .expect("the mock replies");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (120, 34));

        // Anthropic names its counts differently and parses them separately.
        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"text","text":"hi"}],
                "usage":{"input_tokens":"61","output_tokens":12.0}}"#,
        ))
        .await;
        let reply = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .chat(&params, &turns)
            .await
            .expect("the mock replies");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (61, 12));

        // A negative or null count is genuinely unusable and must read as 0, not wrap.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"hi"}}],
                "usage":{"prompt_tokens":-5,"completion_tokens":null}}"#,
        ))
        .await;
        let reply = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .chat(&params, &turns)
            .await
            .expect("the mock replies");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (0, 0));
    }

    /// JSON mode and native tool specs reach the request body on every wire that has them.
    ///
    /// Both are converted by helpers with their own tests, `to_anthropic_tool`,
    /// `to_gemini_decl`, the `response_format` builder, and neither had a test that drove a
    /// request. The failure they permit is quiet rather than loud: JSON mode silently absent
    /// means a weak model stops being constrained to the action shape, so the loop burns
    /// repairs and stops on `RepairsExhausted` with nothing pointing at the cause. Native
    /// specs silently absent means the model is offered no functions and answers in prose.
    ///
    /// Each wire carries them differently, so a shared refactor can break exactly one:
    /// specs verbatim on OpenAI and Azure, `input_schema` blocks on Anthropic,
    /// `functionDeclarations` on Gemini.
    #[tokio::test]
    async fn json_mode_and_native_specs_reach_the_body_in_each_wires_shape() {
        use crate::testing::{MockResponse, MockServer};

        let specs = vec![serde_json::json!({
            "type": "function",
            "function": {
                "name": "lookup",
                "description": "look something up",
                "parameters": { "type": "object" }
            }
        })];
        let params = ChatParams::new("m");
        let turns = [Message::user("hi")];
        let chat_reply = || MockResponse::json(r#"{"choices":[{"message":{"content":"hi"}}]}"#);

        // OpenAI: JSON mode AND specs, both verbatim.
        let server = MockServer::with(chat_reply()).await;
        let _ = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .with_json_mode()
            .with_native_tools(specs.clone())
            .chat(&params, &turns)
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/response_format/json_schema/name"),
            Some(&serde_json::json!("agentic_action")),
            "openai: json mode never reached the body: {body}"
        );
        assert_eq!(
            body.pointer("/tools/0/function/name"),
            Some(&serde_json::json!("lookup")),
            "openai: the native spec never reached the body: {body}"
        );

        // Azure: same spec shape, its own builder.
        let server = MockServer::with(chat_reply()).await;
        let _ = crate::provider::azure::AzureOpenAi::new(server.base_url(), "dep", "k")
            .with_native_tools(specs.clone())
            .chat(&params, &turns)
            .await;
        assert_eq!(
            server
                .first_request()
                .json()
                .pointer("/tools/0/function/name"),
            Some(&serde_json::json!("lookup")),
            "azure: the native spec never reached the body"
        );

        // Anthropic converts to `input_schema`, dropping the OpenAI `function` wrapper.
        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1,"output_tokens":1}}"#,
        ))
        .await;
        let _ = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .with_native_tools(specs.clone())
            .chat(&params, &turns)
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/tools/0/name"),
            Some(&serde_json::json!("lookup")),
            "anthropic: {body}"
        );
        assert!(
            body.pointer("/tools/0/input_schema").is_some(),
            "anthropic: the spec was not converted to this wire's schema shape: {body}"
        );

        // Gemini nests them under `functionDeclarations`.
        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[{"text":"hi"}]}}]}"#,
        ))
        .await;
        let _ = crate::provider::gemini::GeminiNative::with_base_url(server.base_url(), "k")
            .with_native_tools(specs)
            .chat(&params, &turns)
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/tools/0/functionDeclarations/0/name"),
            Some(&serde_json::json!("lookup")),
            "gemini: {body}"
        );
    }

    /// The attachment refusals fire on every adapter, BEFORE anything is sent.
    ///
    /// Bait 17 proves the role check inside `check_attachments` works. It does not prove any
    /// adapter calls it, the existing test invokes the function directly, so an adapter that
    /// dropped the call would keep the bait green while unscannable content walked into the
    /// system prompt, which is the exact guarantee the bait is named for.
    ///
    /// The assertion is that **nothing was sent**: a refusal that happens after the request
    /// has left is not a refusal, it is a wasted round trip and an image already delivered.
    #[tokio::test]
    async fn every_adapter_refuses_a_system_attachment_without_sending_anything() {
        use crate::testing::{MockResponse, MockServer};

        let hostile = || {
            vec![
                Message::system("contract")
                    .with_attachment(crate::message::Attachment::base64("image/png", "QUJD")),
                Message::user("go"),
            ]
        };
        let params = ChatParams::new("m");

        async fn refused(
            name: &str,
            server: &MockServer,
            result: Result<ChatReply, ProviderError>,
        ) {
            match result {
                Err(ProviderError::UnsupportedInput { reason }) => {
                    assert!(reason.contains("system message"), "{name}: {reason}");
                }
                other => panic!("{name} did not refuse a system attachment: {other:?}"),
            }
            assert!(
                server.requests().is_empty(),
                "{name} sent the request before refusing it, the bytes already left"
            );
        }

        let server = MockServer::with(MockResponse::json("{}")).await;
        let result = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .chat(&params, &hostile())
            .await;
        refused("OpenAiCompat", &server, result).await;

        let server = MockServer::with(MockResponse::json("{}")).await;
        let result = crate::provider::azure::AzureOpenAi::new(server.base_url(), "dep", "k")
            .chat(&params, &hostile())
            .await;
        refused("AzureOpenAi", &server, result).await;

        let server = MockServer::with(MockResponse::json("{}")).await;
        let result = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .chat(&params, &hostile())
            .await;
        refused("AnthropicNative", &server, result).await;

        let server = MockServer::with(MockResponse::json("{}")).await;
        let result = crate::provider::gemini::GeminiNative::with_base_url(server.base_url(), "k")
            .chat(&params, &hostile())
            .await;
        refused("GeminiNative", &server, result).await;
    }

    /// What each adapter says it advertises must be what it actually advertises.
    ///
    /// `native_tool_names` is the input to `check_native_wiring`, the guard that refuses a
    /// native-mode run where the model is told about the tools in neither channel. Every
    /// adapter implements it, the trait supplies a default, four decorators forward it, and
    /// nothing in the suite called any of them. `scripts/coverage-split.py` found all six
    /// bodies uncovered at once, which is what an unexercised capability looks like from the
    /// outside.
    ///
    /// It is not a getter. Anthropic and Gemini REWRITE the specs on the way in
    /// (`to_anthropic_tool`, `to_gemini_decl`), both with `filter_map`, so a spec that fails
    /// to convert is dropped silently, and this method is the only thing that would ever
    /// say so. A conversion that lost a name would make `check_native_wiring` report a tool
    /// as missing and refuse a correctly-wired run; one that read the wrong field would
    /// report none and refuse every run on that vendor. Both are total outages of the native
    /// path for one vendor, with the whole suite green.
    #[test]
    fn every_adapter_reports_the_native_functions_it_was_actually_given() {
        // The shape `native_toolset` produces: OpenAI function-calling specs, which is the
        // input every adapter is documented to take.
        let specs = || {
            vec![
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": "lookup",
                        "description": "look a host up",
                        "parameters": { "type": "object", "additionalProperties": false },
                    }
                }),
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": "conclude",
                        "description": "finish",
                        "parameters": { "type": "object" },
                    }
                }),
            ]
        };
        let expected = vec!["lookup".to_string(), "conclude".to_string()];

        assert_eq!(
            crate::provider::openai::OpenAiCompat::new("http://x", None)
                .with_native_tools(specs())
                .native_tool_names(),
            expected,
            "OpenAiCompat"
        );
        assert_eq!(
            crate::provider::azure::AzureOpenAi::new("http://x", "dep", "k")
                .with_native_tools(specs())
                .native_tool_names(),
            expected,
            "AzureOpenAi"
        );
        // Rewritten to `{name, description, input_schema}` on the way in: the name has to
        // survive a different spec shape, not just a clone.
        assert_eq!(
            crate::provider::anthropic::AnthropicNative::new("http://x", "k")
                .with_native_tools(specs())
                .native_tool_names(),
            expected,
            "AnthropicNative"
        );
        // And Gemini additionally sanitizes the schema, including the `additionalProperties`
        // above, which is present in this crate's own generated specs.
        assert_eq!(
            crate::provider::gemini::GeminiNative::with_base_url("http://x", "k")
                .with_native_tools(specs())
                .native_tool_names(),
            expected,
            "GeminiNative"
        );

        // The decorators, which this test's own reasoning names as part of the defect and
        // then did not reach: four of them forward this method, and asserting only the four
        // adapters leaves the wrappers a consumer actually composes, `CachedProvider`,
        // `RetryProvider`, `RateLimitedProvider`, `FallbackProvider`, checked by nobody at
        // run time. A wrapper that answered `Vec::new()` here would refuse every native run
        // it was put around, and the adapters below it would all still pass.
        let wired = || {
            crate::provider::openai::OpenAiCompat::new("http://x", None).with_native_tools(specs())
        };
        assert_eq!(
            crate::provider::cache::CachedProvider::new(
                wired(),
                std::sync::Arc::new(crate::provider::cache::InMemoryCache::new(1)),
            )
            .native_tool_names(),
            expected,
            "CachedProvider"
        );
        assert_eq!(
            crate::provider::retry::RetryProvider::new(wired()).native_tool_names(),
            expected,
            "RetryProvider"
        );
        assert_eq!(
            crate::provider::rate_limit::RateLimitedProvider::new(
                wired(),
                std::time::Duration::from_millis(1),
            )
            .native_tool_names(),
            expected,
            "RateLimitedProvider"
        );
        assert_eq!(
            crate::provider::fallback::FallbackProvider::new(vec![
                std::sync::Arc::new(wired()) as std::sync::Arc<dyn Provider>,
                std::sync::Arc::new(wired()),
            ])
            .native_tool_names(),
            expected,
            "FallbackProvider"
        );

        // An adapter that was never given a toolset advertises nothing, which is what makes
        // `check_native_wiring`'s refusal fire rather than a false pass.
        assert!(
            crate::provider::openai::OpenAiCompat::new("http://x", None)
                .native_tool_names()
                .is_empty(),
            "an adapter with no native tools must advertise none"
        );

        // The trait default, which every provider a consumer writes gets for free. It must
        // be empty rather than, say, panicking or guessing: a custom provider that never
        // heard of native tools is exactly the case `check_native_wiring` must refuse.
        struct Bare;
        #[async_trait::async_trait]
        impl Provider for Bare {
            fn id(&self) -> &str {
                "bare"
            }
            async fn chat(
                &self,
                _params: &ChatParams,
                _messages: &[Message],
            ) -> Result<ChatReply, ProviderError> {
                unreachable!("this test never calls the model")
            }
        }
        assert!(
            Bare.native_tool_names().is_empty(),
            "the trait default must advertise nothing"
        );
    }

    /// A caller-supplied HTTP client is the one that makes the request.
    ///
    /// `with_http_client` exists on five types and none of them had a test. It is how a
    /// consumer supplies a corporate proxy, a pinned root store, a custom timeout, or a
    /// tracing middleware - so a version that stored the client in a field nothing read
    /// would send every request through the built-in client instead, ignoring all of it. The
    /// request still succeeds, which is what makes it silent: the proxy is bypassed and the
    /// pinned roots are not used, and nothing anywhere says so.
    ///
    /// A distinctive `user-agent` is the observable: it is set on the CLIENT, not on any
    /// per-request builder in these adapters, so it can only appear on the wire if the
    /// caller's client is the one that dialled.
    #[tokio::test]
    async fn a_caller_supplied_http_client_is_the_one_that_dials() {
        use crate::testing::{MockResponse, MockServer};

        const MARK: &str = "polarstrike-supplied-client";
        let marked = || {
            reqwest::Client::builder()
                .user_agent(MARK)
                .build()
                .expect("a client with a user agent builds")
        };
        let turns = [Message::user("hi")];
        let reply = || MockResponse::json(r#"{"choices":[{"message":{"content":"hi"}}]}"#);

        async fn dialled_by_the_caller(name: &str, server: &MockServer) {
            let request = server.first_request();
            assert_eq!(
                request.header("user-agent"),
                Some(MARK),
                "{name} ignored the client it was handed, so a consumer's proxy, roots and \
                 timeouts are all silently bypassed"
            );
        }

        let server = MockServer::with(reply()).await;
        let _ = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .with_http_client(marked())
            .chat(&ChatParams::new("m"), &turns)
            .await;
        dialled_by_the_caller("OpenAiCompat", &server).await;

        let server = MockServer::with(reply()).await;
        let _ = crate::provider::azure::AzureOpenAi::new(server.base_url(), "dep", "k")
            .with_http_client(marked())
            .chat(&ChatParams::new("m"), &turns)
            .await;
        dialled_by_the_caller("AzureOpenAi", &server).await;

        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"text","text":"hi"}]}"#,
        ))
        .await;
        let _ = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .with_http_client(marked())
            .chat(&ChatParams::new("m"), &turns)
            .await;
        dialled_by_the_caller("AnthropicNative", &server).await;

        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[{"text":"hi"}]}}]}"#,
        ))
        .await;
        let _ = crate::provider::gemini::GeminiNative::with_base_url(server.base_url(), "k")
            .with_http_client(marked())
            .chat(&ChatParams::new("m"), &turns)
            .await;
        dialled_by_the_caller("GeminiNative", &server).await;
    }

    /// A URL attachment reaches each wire in that vendor's shape, or is refused.
    ///
    /// The inline-bytes arm is tested on every adapter and the URL arm on none, which is the
    /// wrong way round for the two: `Attachment::base64` sends bytes the caller already has,
    /// while `Attachment::url` asks the PROVIDER to fetch something. That is a request the
    /// caller did not make, to a host the caller named, and getting its shape wrong means
    /// either a silently dropped image or a fetch of the wrong thing.
    ///
    /// Three different answers, deliberately: Anthropic takes a typed `url` source, the
    /// OpenAI-shaped wire folds both kinds into one `image_url`, and Gemini has no URL part
    /// at all and refuses rather than quietly sending an image-less request.
    #[tokio::test]
    async fn a_url_attachment_takes_each_vendors_shape_or_is_refused_outright() {
        use crate::message::Attachment;
        use crate::testing::{MockResponse, MockServer};

        const REMOTE: &str = "https://example.invalid/evidence.png";
        let with_url = || {
            vec![
                Message::user("look at this").with_attachment(Attachment::url("image/png", REMOTE)),
            ]
        };
        let params = ChatParams::new("m");

        // Anthropic: a typed source beside the base64 one.
        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"text","text":"ok"}]}"#,
        ))
        .await;
        let _ = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .chat(&params, &with_url())
            .await;
        let body = server.first_request().json();
        let source = body
            .pointer("/messages/0/content/1/source")
            .expect("the image block must be on the request");
        assert_eq!(source["type"], "url", "{source}");
        assert_eq!(source["url"], REMOTE, "{source}");
        assert!(
            source.get("data").is_none(),
            "a URL attachment must not also claim inline data: {source}"
        );

        // OpenAI-shaped: one `image_url` for both kinds, and a URL rides verbatim - NOT
        // wrapped in a `data:` prefix the way inline bytes are.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"ok"}}]}"#,
        ))
        .await;
        let _ = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .chat(&params, &with_url())
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/messages/0/content/1/image_url/url")
                .and_then(serde_json::Value::as_str),
            Some(REMOTE),
            "{body}"
        );

        // Gemini: refused before anything is sent, because this wire has no URL image part
        // and an image-less request would be answered confidently about nothing.
        let server = MockServer::with(MockResponse::json("{}")).await;
        let refusal = crate::provider::gemini::GeminiNative::with_base_url(server.base_url(), "k")
            .chat(&params, &with_url())
            .await;
        match refusal {
            Err(ProviderError::UnsupportedInput { reason }) => assert!(
                reason.contains("no URL image part"),
                "the refusal must say why and what to do instead: {reason}"
            ),
            other => panic!("Gemini must refuse a URL attachment, got {other:?}"),
        }
        assert!(
            server.requests().is_empty(),
            "and refuse BEFORE sending: a request already gone is not refused"
        );
    }

    /// The escape hatch and the omitted temperature reach every wire.
    ///
    /// `finalize_body` has unit tests and `with_provider_params` has a doctest, both assert
    /// the FIELD is set. Neither notices an adapter that stops calling the finalizer, and
    /// there are eight call sites across four adapters. The same
    /// proven-present-but-never-applied gap the attachment and caching tests just closed.
    ///
    /// Gemini is the one worth naming: it nests sampling under `generationConfig`, so its
    /// temperature lives somewhere else entirely and a refactor could break only that wire.
    #[tokio::test]
    async fn vendor_params_and_an_omitted_temperature_reach_every_wire() {
        use crate::testing::{MockResponse, MockServer};

        let params = || {
            ChatParams::new("m")
                .without_temperature()
                .with_provider_params(serde_json::json!({ "reasoning_effort": "high" }))
        };
        let turns = [Message::user("hi")];
        let chat_reply = || MockResponse::json(r#"{"choices":[{"message":{"content":"hi"}}]}"#);

        // OpenAI-compatible.
        let server = MockServer::with(chat_reply()).await;
        let _ = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .chat(&params(), &turns)
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.get("reasoning_effort"),
            Some(&serde_json::json!("high")),
            "openai: the vendor field never reached the body: {body}"
        );
        assert!(
            body.get("temperature").is_none(),
            "openai: an omitted temperature was sent anyway: {body}"
        );

        // Azure shares the finalizer but has its own builders.
        let server = MockServer::with(chat_reply()).await;
        let _ = crate::provider::azure::AzureOpenAi::new(server.base_url(), "dep", "k")
            .chat(&params(), &turns)
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.get("reasoning_effort"),
            Some(&serde_json::json!("high"))
        );
        assert!(body.get("temperature").is_none(), "azure: {body}");

        // Anthropic.
        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1,"output_tokens":1}}"#,
        ))
        .await;
        let _ = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .chat(&params(), &turns)
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.get("reasoning_effort"),
            Some(&serde_json::json!("high"))
        );
        assert!(body.get("temperature").is_none(), "anthropic: {body}");

        // Gemini nests sampling, so the temperature it must OMIT lives under
        // `generationConfig`, a different place, and the one a shared refactor would miss.
        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[{"text":"hi"}]}}]}"#,
        ))
        .await;
        let _ = crate::provider::gemini::GeminiNative::with_base_url(server.base_url(), "k")
            .chat(&params(), &turns)
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.get("reasoning_effort"),
            Some(&serde_json::json!("high")),
            "gemini: {body}"
        );
        assert!(
            body.pointer("/generationConfig/temperature").is_none(),
            "gemini: an omitted temperature was sent inside generationConfig: {body}"
        );

        // A declared temperature still travels, the omission must be a choice, not a
        // regression that silently drops sampling for everyone.
        let server = MockServer::with(chat_reply()).await;
        let _ = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .chat(&ChatParams::new("m").with_temperature(0.7), &turns)
            .await;
        assert_eq!(
            server.first_request().json().get("temperature"),
            Some(&serde_json::json!(0.7))
        );
    }

    /// An attachment reaches the SOCKET in each wire's own shape.
    ///
    /// Every other attachment test calls a renderer directly, `openai_messages`,
    /// `split_transcript`, `build_generate_body`. None drove a request and looked at the
    /// bytes, so dropping the renderer from a request builder would leave all of them green:
    /// the helper still works, it is simply no longer called. That is the same
    /// proven-present-but-never-applied shape this crate has hit before, and multimodal is
    /// the feature least likely to be caught by eye, because nobody reads a base64 payload
    /// in a diff.
    #[tokio::test]
    async fn an_attachment_reaches_the_wire_in_each_shape() {
        use crate::testing::{MockResponse, MockServer};

        const DATA: &str = "QUJD"; // "ABC"
        let message = || {
            Message::user("what is this?")
                .with_attachment(crate::message::Attachment::base64("image/png", DATA))
        };
        let params = ChatParams::new("m");

        // OpenAI-compatible: content parts, inline bytes as a data: URL.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"hi"}}]}"#,
        ))
        .await;
        let _ = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .chat(&params, &[message()])
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/messages/0/content/1/image_url/url"),
            Some(&serde_json::json!(format!("data:image/png;base64,{DATA}"))),
            "openai wire: {body}"
        );

        // Azure shares that renderer, and shares the risk of it being dropped.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"hi"}}]}"#,
        ))
        .await;
        let _ = crate::provider::azure::AzureOpenAi::new(server.base_url(), "dep", "k")
            .chat(&params, &[message()])
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/messages/0/content/1/image_url/url"),
            Some(&serde_json::json!(format!("data:image/png;base64,{DATA}"))),
            "azure wire: {body}"
        );

        // Anthropic: an `image` block carrying a base64 source.
        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1,"output_tokens":1}}"#,
        ))
        .await;
        let _ = crate::provider::anthropic::AnthropicNative::new(server.base_url(), "k")
            .chat(&params, &[message()])
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/messages/0/content/1/source/data"),
            Some(&serde_json::json!(DATA)),
            "anthropic wire: {body}"
        );
        assert_eq!(
            body.pointer("/messages/0/content/1/source/media_type"),
            Some(&serde_json::json!("image/png"))
        );

        // The STREAMED builder is a second request path with the same risk, writing this
        // test found that gap: baiting the streamed renderer left the non-streamed test
        // green, because each adapter builds its request twice.
        let server = MockServer::with(MockResponse::sse(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}

data: [DONE]

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let _ = crate::provider::openai::OpenAiCompat::new(server.base_url(), None)
            .chat_streamed(&params, &[message()], &mut sink)
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/messages/0/content/1/image_url/url"),
            Some(&serde_json::json!(format!("data:image/png;base64,{DATA}"))),
            "openai STREAMED wire: {body}"
        );

        // Gemini: `inlineData` beside the text part.
        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[{"text":"hi"}]}}]}"#,
        ))
        .await;
        let _ = crate::provider::gemini::GeminiNative::with_base_url(server.base_url(), "k")
            .chat(&params, &[message()])
            .await;
        let body = server.first_request().json();
        assert_eq!(
            body.pointer("/contents/0/parts/1/inlineData/data"),
            Some(&serde_json::json!(DATA)),
            "gemini wire: {body}"
        );
    }

    #[test]
    fn an_attachment_on_a_system_message_is_refused_before_any_network_call() {
        // The system role is the ONE tier this crate treats as fully trusted, and an
        // attachment is by definition content it can neither fence nor scan. Letting the
        // two meet would put unscannable material into the trusted tier, an inversion of
        // the whole provenance model, and a silent one.
        let messages = vec![
            Message::system("contract")
                .with_attachment(crate::message::Attachment::base64("image/png", "AAAA")),
        ];
        let error = check_attachments(&messages).expect_err("must refuse");
        let text = error.to_string();
        assert!(text.contains("system message"), "{text}");
        assert!(
            !error.is_retryable(),
            "a refusal by this crate is deterministic; retrying only burns budget"
        );
    }

    #[test]
    fn an_oversized_attachment_is_refused_and_the_reason_names_no_bytes() {
        let huge = "A".repeat(MAX_ATTACHMENT_BYTES + 1);
        let messages =
            vec![
                Message::user("look").with_attachment(crate::message::Attachment::base64(
                    "image/png",
                    huge.clone(),
                )),
            ];
        let error = check_attachments(&messages).expect_err("must refuse");
        let text = error.to_string();
        assert!(text.contains(&MAX_ATTACHMENT_BYTES.to_string()), "{text}");
        assert!(
            !text.contains(&huge[..64]),
            "the reason is logged; it must never echo attachment bytes"
        );

        // And exactly at the cap is allowed, the boundary is inclusive of the cap itself.
        let at_cap = "A".repeat(MAX_ATTACHMENT_BYTES);
        assert!(
            check_attachments(&[Message::user("look")
                .with_attachment(crate::message::Attachment::base64("image/png", at_cap))])
            .is_ok()
        );
    }

    #[test]
    fn a_malformed_media_type_is_refused() {
        for bad in [
            "",
            "image",
            "image/",
            "/png",
            "image/p ng",
            "image/png
",
        ] {
            let messages = vec![
                Message::user("x").with_attachment(crate::message::Attachment::base64(bad, "AAAA")),
            ];
            assert!(
                check_attachments(&messages).is_err(),
                "media type {bad:?} must be refused"
            );
        }
        assert!(
            check_attachments(&[Message::user("x")
                .with_attachment(crate::message::Attachment::base64("image/png", "AAAA"))])
            .is_ok()
        );
    }

    #[test]
    fn the_openai_wire_keeps_its_old_shape_until_an_attachment_forces_parts() {
        // Text-only must be byte-identical to what this crate has always sent.
        let plain = openai_messages(&[Message::user("hello")]);
        assert_eq!(
            plain,
            vec![serde_json::json!({ "role": "user", "content": "hello" })]
        );

        // With an attachment, content becomes the parts array this wire uses, and inline
        // bytes ride as a data: URL.
        let with_image = openai_messages(&[Message::user("what is this?")
            .with_attachment(crate::message::Attachment::base64("image/png", "QUJD"))]);
        assert_eq!(
            with_image[0].pointer("/content/0/text"),
            Some(&serde_json::json!("what is this?"))
        );
        assert_eq!(
            with_image[0].pointer("/content/1/image_url/url"),
            Some(&serde_json::json!("data:image/png;base64,QUJD"))
        );
    }

    #[test]
    fn an_omitted_temperature_sends_no_temperature_key_at_all() {
        // The gap this closes: `temperature` was a non-optional f64 written unconditionally
        // on all four wires, so there was no way to NOT send it. A reasoning model that
        // refuses a temperature was therefore unreachable through every adapter in the
        // crate, and the only escape was a hand-written Provider.
        let mut body = serde_json::json!({ "model": "m", "messages": [] });
        finalize_body(&mut body, &ChatParams::new("m").without_temperature());
        assert!(
            body.get("temperature").is_none(),
            "an omitted temperature must be absent, not null or defaulted: {body}"
        );

        let mut body = serde_json::json!({ "model": "m", "messages": [] });
        finalize_body(&mut body, &ChatParams::new("m"));
        assert_eq!(
            body.get("temperature"),
            Some(&serde_json::json!(0.1)),
            "the default is unchanged for everyone who never asked"
        );
    }

    #[test]
    fn provider_params_reach_the_body_and_win_over_what_the_adapter_set() {
        // The escape hatch's whole purpose: reach a vendor knob the crate never named,
        // without forking an adapter to do it.
        let mut body = serde_json::json!({ "model": "m", "max_tokens": 100 });
        finalize_body(
            &mut body,
            &ChatParams::new("m")
                .without_temperature()
                .with_provider_params(serde_json::json!({
                    "thinking": { "type": "adaptive" },
                    "max_tokens": 4_096,
                })),
        );
        assert_eq!(
            body.pointer("/thinking/type"),
            Some(&serde_json::json!("adaptive"))
        );
        assert_eq!(
            body.get("max_tokens"),
            Some(&serde_json::json!(4_096)),
            "merged last, so the caller's override wins. That is what makes it an escape"
        );
        assert_eq!(
            body.get("model"),
            Some(&serde_json::json!("m")),
            "untouched"
        );
    }

    #[test]
    fn a_nested_config_block_is_extended_not_replaced() {
        // Gemini nests its sampling parameters. A shallow merge would erase the
        // temperature and token cap the adapter just built in order to add one field
        // beside them, silently sending a different request than the caller configured.
        let mut body = serde_json::json!({
            "contents": [],
            "generationConfig": { "temperature": 0.1, "maxOutputTokens": 100 },
        });
        merge_params(
            &mut body,
            &serde_json::json!({ "generationConfig": { "thinkingConfig": { "thinkingBudget": 0 } } }),
        );
        assert_eq!(
            body.pointer("/generationConfig/temperature"),
            Some(&serde_json::json!(0.1)),
            "the sibling the adapter set must survive: {body}"
        );
        assert_eq!(
            body.pointer("/generationConfig/maxOutputTokens"),
            Some(&serde_json::json!(100))
        );
        assert_eq!(
            body.pointer("/generationConfig/thinkingConfig/thinkingBudget"),
            Some(&serde_json::json!(0))
        );
    }

    #[test]
    fn a_non_object_override_is_ignored_rather_than_replacing_the_request() {
        // Defensive: the alternative to ignoring a scalar here is replacing the whole
        // body with it, which would send a request carrying no transcript at all.
        let original = serde_json::json!({ "model": "m", "messages": ["keep me"] });
        for absurd in [
            serde_json::json!("a string"),
            serde_json::json!(42),
            serde_json::json!(null),
            serde_json::json!(["an", "array"]),
        ] {
            let mut body = original.clone();
            merge_params(&mut body, &absurd);
            assert_eq!(body, original, "a non-object override must be inert");
        }
    }

    #[test]
    fn every_chat_reply_field_is_reachable_through_the_builder_chain() {
        // `ChatReply` is `#[non_exhaustive]`, so outside this crate the builder chain is
        // the ONLY way to construct one. The exhaustive destructure below stops compiling
        // the moment a field is added, forcing that field to get a builder step in the
        // same change, otherwise external `Provider` adapters could never set it.
        let ChatReply {
            content,
            prompt_tokens,
            completion_tokens,
            model,
            provider,
            served_from_cache,
            cache_read_tokens,
            cache_write_tokens,
        } = ChatReply::new("answer")
            .with_usage(120, 34)
            .served_by("openai_compat", "gpt-4o")
            .with_cache_tokens(900, 40)
            .from_cache();
        assert_eq!(content, "answer");
        assert_eq!((prompt_tokens, completion_tokens), (120, 34));
        assert_eq!(
            (provider.as_str(), model.as_str()),
            ("openai_compat", "gpt-4o")
        );
        assert!(served_from_cache);
        assert_eq!((cache_read_tokens, cache_write_tokens), (900, 40));
    }

    #[test]
    fn prompt_cache_tokens_cross_into_the_session_as_spend_not_as_a_cache_hit() {
        // The two caches bill in OPPOSITE directions, and the whole risk of this feature
        // is conflating them. A response-cache hit means no call was made, so its tokens
        // are reported and never gated. A prompt-cache read means the call WAS made and
        // WAS billed, just cheaper, so it has to arrive as gated spend. If these ever
        // merge, a long cached run walks straight through the ceiling it was given.
        let live = ChatReply::new("answer")
            .with_usage(50, 10)
            .with_cache_tokens(4_000, 120)
            .served_by("anthropic", "claude-opus-5");
        let crossed = ModelReply::from(&live);
        assert!(
            !crossed.served_from_cache,
            "prompt-cache traffic is not a response-cache hit"
        );
        assert_eq!(crossed.cache_read_tokens, 4_000);
        assert_eq!(crossed.cache_write_tokens, 120);
    }

    #[test]
    fn a_cached_reply_crosses_into_the_session_still_marked_as_cached() {
        // The session enforces hard token and cost ceilings. A cache hit carries the
        // ORIGINAL call's token counts, so charging them would let a fully-cached run
        // exhaust a budget it never spent, inverting the cache's whole purpose. The
        // flag has to survive the conversion for the session to exclude them.
        let live = ChatReply::new("answer")
            .with_usage(120, 34)
            .served_by("openai_compat", "gpt-4o");
        let reply: ModelReply<'_> = (&live).into();
        assert!(!reply.served_from_cache);
        assert_eq!(reply.content, "answer");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (120, 34));
        assert_eq!(
            reply.attribution,
            Some(Attribution::new("gpt-4o", "openai_compat"))
        );

        let cached = live.clone().from_cache();
        let reply: ModelReply<'_> = (&cached).into();
        assert!(reply.served_from_cache);
        // A cache hit still reports the original call's attribution and token counts.
        // They are reported, just not gated.
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (120, 34));
        assert_eq!(reply.attribution, Some(live.attribution()));
    }

    #[test]
    fn only_transient_failures_are_retryable_and_only_rate_limiting_advertises_a_delay() {
        // A 400 or 404 is a request the endpoint will refuse identically forever.
        // Retrying it burns the session's budget and buries the real error behind a
        // generic "gave up after N attempts".
        assert!(ProviderError::Transport("connection reset".into()).is_retryable());
        assert!(
            ProviderError::RateLimited {
                retry_after: None,
                body: String::new()
            }
            .is_retryable()
        );
        assert!(!ProviderError::Malformed.is_retryable());

        for status in [408, 409, 429, 500, 502, 503, 599] {
            assert!(is_retryable_status(status), "{status} should be retryable");
            assert!(
                ProviderError::Status {
                    status,
                    body: String::new()
                }
                .is_retryable(),
                "{status} should be retryable through the error"
            );
        }
        for status in [200, 400, 401, 403, 404, 422, 499, 600] {
            assert!(!is_retryable_status(status), "{status} must not be retried");
            assert!(
                !ProviderError::Status {
                    status,
                    body: String::new()
                }
                .is_retryable(),
                "{status} must not be retried through the error"
            );
        }

        // Only rate limiting carries a server-advertised delay; everything else leaves
        // the pacing decision to the retry layer.
        assert_eq!(
            ProviderError::RateLimited {
                retry_after: Some(Duration::from_secs(3)),
                body: String::new()
            }
            .retry_after(),
            Some(Duration::from_secs(3))
        );
        assert_eq!(ProviderError::Transport("x".into()).retry_after(), None);
        assert_eq!(
            ProviderError::Status {
                status: 500,
                body: String::new()
            }
            .retry_after(),
            None
        );
        assert_eq!(ProviderError::Malformed.retry_after(), None);
    }

    /// Fetch a canned response through a real client so `error_from_response` is handed a
    /// real `reqwest::Response`, with headers and body arriving in wire order.
    async fn error_for(response: MockResponse) -> ProviderError {
        let server = MockServer::with(response).await;
        let raw = reqwest::Client::new()
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        error_from_response(raw).await
    }

    #[tokio::test]
    async fn a_429_becomes_rate_limiting_with_its_advertised_delay_and_anything_else_a_status() {
        // `Retry-After` lives in the headers and the body is consumed by value, so the
        // header has to be read first, swapping those two statements loses the delay
        // entirely and a retry layer goes back to guessing.
        match error_for(MockResponse::status(429, "slow down").header("retry-after", "12")).await {
            ProviderError::RateLimited { retry_after, body } => {
                assert_eq!(retry_after, Some(Duration::from_secs(12)));
                assert_eq!(body, "slow down");
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }

        // The HTTP-date form of Retry-After is not guessed at, an unparsed delay is
        // reported as absent rather than as a fabricated number.
        match error_for(
            MockResponse::status(429, "slow down")
                .header("retry-after", "Wed, 21 Oct 2015 07:28:00 GMT"),
        )
        .await
        {
            ProviderError::RateLimited { retry_after, .. } => assert_eq!(retry_after, None),
            other => panic!("expected RateLimited, got {other:?}"),
        }

        // A 429 with no header at all is still rate limiting, not a generic status.
        match error_for(MockResponse::status(429, "")).await {
            ProviderError::RateLimited { retry_after, body } => {
                assert_eq!(retry_after, None);
                assert!(body.is_empty());
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }

        match error_for(MockResponse::status(503, "upstream down")).await {
            ProviderError::Status { status, body } => {
                assert_eq!(status, 503);
                assert_eq!(body, "upstream down");
            }
            other => panic!("expected Status, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_captured_error_body_is_scrubbed_before_it_is_bounded() {
        // The ordering is the security property. Bounding first cuts a credential that
        // straddles the cap into a short fragment, and a short fragment no longer looks
        // like an opaque credential to the scrubber, so it survives into every
        // consumer's log. Reverting `scrub` and `take` here fails this test.
        let credential = "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8S9t0";
        assert_eq!(credential.len(), 40);
        let filler = "x".repeat(ERROR_BODY_CAP - 20);
        let error = error_for(MockResponse::status(401, format!("{filler} {credential}"))).await;
        let ProviderError::Status { body, .. } = error else {
            panic!("expected Status");
        };
        assert!(body.contains(REDACTION), "not redacted: {body}");
        // The prefix a bound-then-scrub implementation would leave behind.
        assert!(
            !body.contains(&credential[..19]),
            "a credential fragment survived: {body}"
        );

        // A long body is still bounded, and the operator keeps the head of the real
        // upstream message, the excerpt is kept rather than dropped for exactly that.
        let error = error_for(MockResponse::status(
            400,
            format!("model not found {}", "a".repeat(1000)),
        ))
        .await;
        let ProviderError::Status { body, .. } = error else {
            panic!("expected Status");
        };
        assert_eq!(body.chars().count(), ERROR_BODY_CAP);
        assert!(body.starts_with("model not found"));
    }

    #[tokio::test]
    async fn an_error_body_beyond_the_scrub_input_cap_still_yields_the_head_of_the_diagnostic() {
        // The defect this guards: `error_from_response` read the ENTIRE error body with
        // `text()` before scrubbing, so a hostile or broken upstream answering a failure
        // with gigabytes was fully resident, twice, since scrub allocates a same-size
        // output, for 300 kept characters. The raw read now stops at SCRUB_INPUT_CAP,
        // and cutting there cannot disturb the excerpt: the kept head sits three orders
        // of magnitude before the cut.
        let error = error_for(MockResponse::status(
            502,
            format!(
                "upstream exploded {}",
                "a".repeat(SCRUB_INPUT_CAP + 16 * 1024)
            ),
        ))
        .await;
        let ProviderError::Status { status, body } = error else {
            panic!("expected Status");
        };
        assert_eq!(status, 502);
        assert_eq!(body.chars().count(), ERROR_BODY_CAP);
        assert!(body.starts_with("upstream exploded"));
    }

    #[tokio::test]
    async fn a_body_prefix_read_stops_at_its_cap_and_keeps_what_a_dying_body_delivered() {
        // The cap is exercised with a small limit over a real socket, the production
        // constant is far too large to test. Exactly `max_bytes` survive from an
        // oversized body: one byte more re-opens the unbounded ingest, one byte fewer
        // shortens every legitimate diagnostic.
        let server = MockServer::with(MockResponse::status(500, "e".repeat(2_000))).await;
        let raw = reqwest::Client::new()
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        let body = read_body_prefix(raw, 512).await;
        assert_eq!(body.len(), 512);
        assert!(body.iter().all(|&byte| byte == b'e'));

        // A body that dies mid-read keeps whatever arrived: the caller is salvaging a
        // diagnostic from a response that is already a failure, and a dead body must
        // degrade to a shorter excerpt, never to a second error.
        let server =
            MockServer::with(MockResponse::status(500, "diagnostic then gone").truncated_after(10))
                .await;
        let raw = reqwest::Client::new()
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        let body = read_body_prefix(raw, 512).await;
        assert!(body.len() <= 10, "kept more than the wire delivered");
        assert!(b"diagnostic then gone".starts_with(&body[..]));
    }

    #[tokio::test]
    async fn a_success_body_over_the_byte_cap_is_refused_as_malformed_not_read_whole() {
        // The defect this guards: every adapter's non-streaming path was a bare
        // `response.json()`, so an endpoint answering 200 with an endless body grew the
        // process without limit, the streamed path was capped, the plain path was not.
        let server = MockServer::with(MockResponse::json(format!(
            r#"{{"pad":"{}"}}"#,
            "x".repeat(600)
        )))
        .await;
        let raw = reqwest::Client::new()
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        let error = read_json_body(raw, 256).await.unwrap_err();
        // Malformed, not Transport: Transport is retryable, and retrying an endpoint
        // that just answered with a flood re-downloads the flood.
        assert!(matches!(error, ProviderError::Malformed), "{error:?}");
        assert!(!error.is_retryable());
    }

    #[tokio::test]
    async fn a_success_body_under_the_cap_parses_and_one_that_dies_mid_read_is_transport() {
        // The classification has to match the streamed path: a dropped connection is a
        // transport fault the retry layer may re-attempt, while an in-cap body parses
        // exactly as `response.json()` did before the bound existed.
        let server = MockServer::start(vec![
            MockResponse::json(r#"{"ok":true}"#),
            MockResponse::json(r#"{"ok":true}"#).truncated_after(4),
        ])
        .await;
        let client = reqwest::Client::new();

        let raw = client
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        let value = read_json_body(raw, 256)
            .await
            .expect("an in-cap body parses");
        assert_eq!(value["ok"], json!(true));

        let raw = client
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        let error = read_json_body(raw, 256).await.unwrap_err();
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
    }

    #[test]
    fn token_counts_in_the_wrong_json_type_coerce_instead_of_zeroing_the_spend_gate() {
        // The defect this guards: `as_u64` alone returns None for "120000", 120000.0 and
        // -5, all shapes real OpenAI-compatible backends emit, so every such round was
        // accounted at zero and max_total_tokens / max_cost_micros never fired.
        assert_eq!(lenient_token_count(Some(&json!(120))), 120);
        assert_eq!(lenient_token_count(Some(&json!("120"))), 120);
        assert_eq!(lenient_token_count(Some(&json!(" 120 "))), 120);
        assert_eq!(lenient_token_count(Some(&json!(120.0))), 120);
        // Fractional truncates toward zero, never rounded up to a count nobody reported.
        assert_eq!(lenient_token_count(Some(&json!(120.9))), 120);
        // A negative clamps to 0, never coerces to a magnitude.
        assert_eq!(lenient_token_count(Some(&json!(-5))), 0);
        assert_eq!(lenient_token_count(Some(&json!(-5.5))), 0);
        assert_eq!(lenient_token_count(Some(&json!("-5"))), 0);
        // Absent, null and uncoercible are the honest "unreported" zero.
        assert_eq!(lenient_token_count(None), 0);
        assert_eq!(lenient_token_count(Some(&json!(null))), 0);
        assert_eq!(lenient_token_count(Some(&json!("many"))), 0);
        assert_eq!(lenient_token_count(Some(&json!({ "n": 1 }))), 0);
        // An absurd float saturates instead of wrapping, the session's saturating adds
        // then stop the spend gate early rather than sailing past it.
        assert_eq!(lenient_token_count(Some(&json!(1e30))), u64::MAX);
    }

    /// A minimal SSE line parser for the shared driver: `data: <text>` is a delta and
    /// `usage: <prompt>,<completion>` folds token counts. Deliberately not the OpenAI
    /// one, `stream_sse` must be agnostic to the vendor's line shape.
    fn parse_test_line(line: &str, usage: &mut StreamTally) -> Option<String> {
        if let Some(numbers) = line.strip_prefix("usage:") {
            let mut parts = numbers.trim().split(',');
            usage.prompt_tokens = parts.next()?.trim().parse().ok()?;
            usage.completion_tokens = parts.next()?.trim().parse().ok()?;
            return None;
        }
        let data = line.strip_prefix("data:")?.trim();
        (!data.is_empty()).then(|| data.to_string())
    }

    /// Drive one canned SSE body through `stream_sse`, returning the reply and everything
    /// the delta sink saw.
    async fn drive_sse(response: MockResponse) -> (Result<ChatReply, ProviderError>, Vec<String>) {
        let server = MockServer::with(response).await;
        let raw = reqwest::Client::new()
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        let mut deltas: Vec<String> = Vec::new();
        let mut sink = |delta: &str| deltas.push(delta.to_string());
        let reply = stream_sse(raw, MAX_RESPONSE_BYTES, parse_test_line, &mut sink).await;
        (reply, deltas)
    }

    #[tokio::test]
    async fn a_stream_folds_usage_and_counts_a_final_line_that_never_got_its_newline() {
        // Endpoints routinely close the stream straight after the last payload without a
        // trailing newline. Dropping that line loses the last token of the answer, and
        // with a one-line reply, the whole answer.
        let (reply, deltas) = drive_sse(MockResponse::sse(
            "data: Héllo\ndata: 世界\nusage: 11,5\n: keep-alive\ndata: tail-without-newline",
        ))
        .await;
        let reply = reply.expect("a complete stream yields a reply");

        assert_eq!(deltas, ["Héllo", "世界", "tail-without-newline"]);
        // Multibyte characters survive byte-for-byte: lines are byte-buffered and decoded
        // whole, never decoded per raw network chunk.
        assert_eq!(reply.content, "Héllo世界tail-without-newline");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (11, 5));
        // Attribution belongs to the calling adapter, which knows which transport ran,
        // the shared driver deliberately leaves it blank rather than guessing.
        assert!(reply.provider.is_empty());
        assert!(reply.model.is_empty());
    }

    #[tokio::test]
    async fn a_stream_that_produces_no_content_is_refused_like_its_non_streamed_twin() {
        // THE DEFECT THIS EXISTS FOR: the two doors disagreed about the same condition.
        // `parse_chat_response` refuses a reply carrying no content -- it is not an empty
        // answer, it is a response that produced nothing -- while this side returned
        // `Ok("")`. Found by streaming a body whose only frame is `[DONE]`, which is what a
        // filtered or immediately-stopped completion looks like on the wire.
        //
        // Leniency here is not harmless. An empty assistant turn reaches the session, fails
        // to parse as an action, and spends a repair round; the other door fails honestly and
        // non-retryably on the first.
        let server = MockServer::with(MockResponse::sse("usage: 7, 0\n: keepalive\n")).await;
        let raw = reqwest::Client::new()
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        let mut deltas: Vec<String> = Vec::new();
        let mut sink = |delta: &str| deltas.push(delta.to_string());
        let reply = stream_sse(raw, MAX_RESPONSE_BYTES, parse_test_line, &mut sink).await;

        assert!(
            matches!(reply, Err(ProviderError::Malformed)),
            "a stream that produced nothing must not read as an empty answer: {reply:?}"
        );
        assert!(
            !reply.unwrap_err().is_retryable(),
            "the same stream replays the same nothing"
        );
        assert!(
            deltas.is_empty(),
            "nothing was streamed, so nothing was emitted"
        );
    }

    #[tokio::test]
    async fn a_stream_that_exceeds_the_byte_cap_is_refused_as_malformed_not_accumulated() {
        // The defect this guards: the SSE buffer accumulated whatever the server sent, so a
        // broken or hostile endpoint that streams forever turned one chat call into
        // unbounded memory growth in the host process. The cap is exercised over a real
        // socket with a small limit, the production constant is far too large to test.
        let body = format!("data: {}\ndata: {}\n", "x".repeat(600), "y".repeat(600));
        let server = MockServer::with(MockResponse::sse(&body)).await;
        let raw = reqwest::Client::new()
            .get(server.base_url())
            .send()
            .await
            .expect("the mock server answered");
        let mut deltas: Vec<String> = Vec::new();
        let mut sink = |delta: &str| deltas.push(delta.to_string());
        let reply = stream_sse(raw, 256, parse_test_line, &mut sink).await;

        // Malformed, not Transport: Transport is retryable, and retrying an endpoint that
        // just proved it floods would re-download the flood.
        assert!(
            matches!(reply, Err(ProviderError::Malformed)),
            "expected Malformed, got {reply:?}"
        );
        assert!(
            !reply.unwrap_err().is_retryable(),
            "an over-cap stream must not be retried"
        );
    }

    #[tokio::test]
    async fn a_stream_of_many_tiny_lines_is_processed_completely_and_in_order() {
        // The line scanner keeps a cursor and drains once per network chunk; the previous
        // shape re-scanned from the start and shifted the buffer once PER LINE, which was
        // quadratic on exactly this input. 2000 lines is enough that a regression to the
        // quadratic shape is visible in test time, while the assertion itself is about
        // correctness: every line survives, in order, none duplicated.
        let body: String = (0..2_000).map(|i| format!("data: d{i}\n")).collect();
        let (reply, deltas) = drive_sse(MockResponse::sse(&body)).await;
        let reply = reply.expect("a complete stream yields a reply");

        assert_eq!(deltas.len(), 2_000);
        assert_eq!(deltas[0], "d0");
        assert_eq!(deltas[1_999], "d1999");
        assert!(reply.content.starts_with("d0d1d2"));
        assert!(reply.content.ends_with("d1998d1999"));
    }

    #[tokio::test]
    async fn a_stream_that_dies_mid_body_is_a_transport_error_not_a_short_reply() {
        // Returning the partial content instead would hand the protocol a truncated
        // answer and let the loop treat a dropped connection as a real conclusion.
        let (reply, deltas) = drive_sse(
            MockResponse::sse("data: first\ndata: second-never-arrives\n").truncated_after(12),
        )
        .await;
        assert!(
            matches!(reply, Err(ProviderError::Transport(_))),
            "expected Transport, got {reply:?}"
        );
        // Whatever complete lines arrived may have been shown live, but no reply is
        // produced from a broken stream.
        assert!(deltas.len() <= 1, "deltas: {deltas:?}");
    }

    #[test]
    fn a_conclude_call_whose_arguments_are_not_an_object_still_ends_the_session() {
        // Some OpenAI-compatible backends send `arguments` as a bare string or null.
        // Dropping the call would strand a model that had already decided to finish, and
        // the loop would then burn rounds until a bound stopped it.
        let action = calls_to_action(vec![("conclude".to_string(), json!("all done"))]).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&action).unwrap();
        assert_eq!(parsed, json!({ "action": "conclude" }));

        // No calls at all is not an action, plain content passes through untouched.
        assert!(calls_to_action(Vec::new()).is_none());
    }

    /// The smallest possible external adapter: it overrides only `chat`, so every trait
    /// default is exercised exactly as a downstream implementation receives it.
    struct MinimalProvider;

    #[async_trait]
    impl Provider for MinimalProvider {
        async fn chat(
            &self,
            params: &ChatParams,
            messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Ok(ChatReply::new(format!(
                "{} saw {} messages",
                params.model,
                messages.len()
            )))
        }
    }

    #[tokio::test]
    async fn a_provider_that_overrides_only_chat_is_still_listable_and_streamable() {
        let provider = MinimalProvider;
        // An unattributed run is honestly LABELLED unattributed rather than silently
        // mislabelled with whatever model happened to be configured.
        assert_eq!(provider.id(), "unknown");
        // Many local and proxy endpoints expose no listing; that must not be an error,
        // or model discovery fails closed on an endpoint that works fine.
        assert_eq!(provider.list_models().await.unwrap(), Vec::<String>::new());

        let mut deltas: Vec<String> = Vec::new();
        let mut sink = |delta: &str| deltas.push(delta.to_string());
        let reply = provider
            .chat_streamed(&ChatParams::new("m"), &[Message::user("hi")], &mut sink)
            .await
            .unwrap();
        assert_eq!(reply.content, "m saw 1 messages");
        // The default fires the callback exactly once, with the whole reply, so every
        // provider is streamable even without an incremental transport.
        assert_eq!(deltas, ["m saw 1 messages"]);
    }
}

/// `client` without `tls-ring`: the application brings its own TLS provider. When it has not,
/// building a client must report that, because reqwest panics instead. Run with
/// `cargo test --no-default-features --features client --lib no_tls_provider`.
#[cfg(all(test, feature = "client", not(feature = "tls-ring")))]
mod no_tls_provider_tests {
    use super::{BuildHttpClient, NO_TLS_PROVIDER};

    #[test]
    fn a_missing_tls_provider_is_an_error_not_a_panic() {
        // Nothing in this build compiles a provider in, and no test installs one.
        assert!(rustls::crypto::CryptoProvider::get_default().is_none());
        let built = reqwest::Client::builder().build_http_client();
        assert_eq!(built.err().as_deref(), Some(NO_TLS_PROVIDER));
    }

    #[tokio::test]
    async fn an_adapter_without_a_tls_provider_fails_its_first_call() {
        use crate::message::Message;
        use crate::provider::openai::OpenAiCompat;
        use crate::provider::{ChatParams, Provider};
        let provider = OpenAiCompat::new("http://127.0.0.1:9", None).with_transport_retries(0);
        let failed = provider
            .chat(&ChatParams::new("model"), &[Message::user("hello")])
            .await
            .expect_err("no client could be built, so no request can be sent");
        assert!(
            failed
                .to_string()
                .contains("no TLS crypto provider is installed"),
            "{failed}"
        );
    }
}
