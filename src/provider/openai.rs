//! The OpenAI-compatible adapter: `POST {base}/chat/completions`, `GET {base}/models`.
//!
//! This is the lingua-franca wire shape (OpenAI, Azure OpenAI gateways, Ollama, vLLM,
//! LM Studio, llama.cpp servers, most proxies). Ported from a production transport;
//! transient transport failures retry with capped exponential backoff.

use super::BuildHttpClient;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{ChatParams, ChatReply, Provider, ProviderError};
use crate::message::Message;
use crate::secret::SecretString;

/// This adapter's [`Provider::id`].
pub const PROVIDER_ID: &str = "openai_compat";

/// An OpenAI-compatible endpoint.
///
/// # Examples
///
/// ```
/// use polarstrike_agentic::provider::known;
/// use polarstrike_agentic::provider::openai::OpenAiCompat;
///
/// // Any server that speaks the OpenAI wire, here a keyless vLLM server.
/// let local = OpenAiCompat::new("http://localhost:8000/v1", None);
///
/// // The `known` catalog pins the base URL of the common hosted ones.
/// let hosted = known::openai(std::env::var("OPENAI_API_KEY").unwrap_or_default());
/// ```
#[derive(Debug, Clone)]
pub struct OpenAiCompat {
    base_url: String,
    api_key: Option<SecretString>,
    http: Result<reqwest::Client, String>,
    transport_retries: u32,
    native_tools: Option<Vec<Value>>,
    /// Optional `response_format` constraint sent on every request. Set to JSON mode
    /// (`{"type":"json_object"}`) so even weak/local models are forced to emit valid JSON the
    /// action protocol can parse, the key to reliable agentic tool-calls with ANY model, no
    /// cloud dependency. `None` leaves output unconstrained (natural-language replies).
    response_format: Option<Value>,
}

impl OpenAiCompat {
    /// An adapter for `base_url` (e.g. `https://api.openai.com/v1`,
    /// `http://127.0.0.1:11434/v1`). Pass a ready API key or `None` for keyless local
    /// endpoints, resolving key references from a secret store is the consumer's job.
    ///
    /// The key is contained in a [`SecretString`] the moment it arrives, so it cannot reach
    /// a log through this adapter's `Debug`.
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build_http_client();
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.map(Into::into),
            http,
            transport_retries: 2,
            native_tools: None,
            response_format: None,
        }
    }

    /// Constrain every reply to the ACTION shape via a JSON schema that REQUIRES the `action`
    /// field (`response_format: {"type":"json_schema", ...}`). Plain JSON mode only guarantees a
    /// JSON object, a weak model can still emit `{"reasoning":...}` with no `action`, which the
    /// protocol rejects. Requiring `action` (with optional `tool`/`input`, additional keys allowed
    /// for `conclude`) forces even small local models into a parseable tool/conclude call each turn.
    /// OpenAI/Azure and recent Ollama/vLLM honor `json_schema`; use for the ACTION loop only.
    #[must_use]
    pub fn with_json_mode(mut self) -> Self {
        self.response_format = Some(json!({
            "type": "json_schema",
            "json_schema": {
                "name": "agentic_action",
                "strict": false,
                "schema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string" },
                        "tool": { "type": "string" },
                        "input": { "type": "object" }
                    },
                    "required": ["action"],
                    "additionalProperties": true
                }
            }
        }));
        self
    }

    /// Switch to native function-calling: `specs` (e.g. from
    /// [`ToolRegistry::native_specs`](crate::tool::ToolRegistry::native_specs) plus
    /// [`conclude_function_spec`]) ride as the request's `tools`, and `tool_calls`
    /// replies are normalized back into the kernel's JSON action shape, so models tuned
    /// for function calling emit reliable structured calls while the session and
    /// protocol stay unchanged. Assumes the protocol's default verbs (`tool`/`conclude`).
    #[must_use]
    pub fn with_native_tools(mut self, specs: Vec<Value>) -> Self {
        self.native_tools = Some(specs);
        self
    }

    /// Override the whole-request timeout (default 120 s).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.http = reqwest::Client::builder()
            .timeout(timeout)
            .build_http_client();
        self
    }

    /// Use a caller-supplied HTTP client instead of the built-in one.
    ///
    /// The seam for everything a network requires and this crate cannot guess: a private
    /// CA bundle, a corporate egress proxy, client certificates for mTLS, connection-pool
    /// tuning, or tracing middleware. Without it those are unreachable, an adapter that
    /// builds its own client privately cannot be deployed inside an estate that mandates any
    /// of them, whatever else the crate gets right.
    ///
    /// The client is used verbatim, **including its timeout**, which replaces this
    /// adapter's default. Build the timeout into the client you pass.
    ///
    /// Order matters against [`with_timeout`](Self::with_timeout): that method builds a
    /// FRESH client, so calling it afterwards discards the one passed here.
    #[must_use]
    pub fn with_http_client(mut self, http: reqwest::Client) -> Self {
        self.http = Ok(http);
        self
    }

    /// The HTTP client, or the reason it could not be built.
    ///
    /// Building a `reqwest::Client` is fallible and this constructor returns `Self`, so the
    /// error is carried here instead of panicking. Routed through `transport_error` so the
    /// reason is scrubbed and bounded like any other transport failure, the builder's
    /// message can name a caller-supplied `base_url`.
    fn client(&self) -> Result<&reqwest::Client, ProviderError> {
        self.http
            .as_ref()
            .map_err(|why| super::transport_error(why))
    }

    /// Override how many times a pure transport failure is retried (default 2).
    #[must_use]
    pub fn with_transport_retries(mut self, retries: u32) -> Self {
        self.transport_retries = retries;
        self
    }

    /// The endpoint base URL this adapter is bound to (normalized, no trailing slash).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn authed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            // The one place the key leaves containment: building the header that needs it.
            Some(key) => request.bearer_auth(key.expose()),
            None => request,
        }
    }

    /// Stamp the attribution the endpoint reported (falling back to the requested model)
    /// onto a parsed reply.
    fn attribute(&self, reply: ChatReply, value: &Value, params: &ChatParams) -> ChatReply {
        let served = value
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&params.model);
        reply.served_by(PROVIDER_ID, served)
    }

    async fn chat_streamed_inner(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        super::check_attachments(messages)?;
        let mut body = json!({
            "model": params.model,
            "messages": super::openai_messages(messages),
            "stream": true,
            // Ask for the final usage chunk in the stream; without this an OpenAI-compatible
            // server reports zero tokens for streamed calls.
            "stream_options": { "include_usage": true },
        });
        if let Some(max) = params.max_tokens {
            body["max_tokens"] = json!(max);
        }
        if let Some(rf) = &self.response_format {
            body["response_format"] = rf.clone();
        }
        let url = format!("{}/chat/completions", self.base_url);
        super::finalize_body(&mut body, params);
        let response = self
            .authed(self.client()?.post(&url).json(&body))
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
        if !response.status().is_success() {
            return Err(super::error_from_response(response).await);
        }
        let reply = super::stream_sse(
            response,
            super::MAX_RESPONSE_BYTES,
            parse_sse_line,
            on_delta,
        )
        .await?;
        // A streamed body carries no top-level `model`, so the requested id is the honest
        // best answer here.
        Ok(reply.served_by(PROVIDER_ID, &params.model))
    }
}

/// Parse a chat-completions response body into a [`ChatReply`]. Pure, so the shape
/// contract is unit-testable without a server. Attribution is stamped by the caller, which
/// is the only layer that knows which adapter ran.
pub(crate) fn parse_chat_response(value: &Value) -> Result<ChatReply, ProviderError> {
    let content = value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        // `content: null` with `finish_reason: content_filter` is the documented shape for a
        // filtered answer, not a broken body. An empty `choices` array states no reason, and
        // the fallback message says so rather than inventing one.
        //
        // An empty *string* is the same refusal wearing a different shape, and it is the one
        // that used to get through: `as_str` succeeds on `""`, so a filtered reply arrived as
        // `Ok(content: "")`, a turn the model never produced, indistinguishable from a real
        // empty answer. Anthropic and Gemini both rejected it and the streamed path rejects
        // it; this parser was the only way into the crate that did not. Tool calls are
        // normalized and returned before this line in both adapters that use it, so a
        // native tool-call reply, which legitimately carries no text, never reaches here.
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            // `message.refusal` first. When the model declines, the vendor puts its
            // stated refusal there and leaves `finish_reason` at `stop`, a normal
            // completion, so reading only `finish_reason` reports `stop` as the
            // explanation while the sentence explaining the decline sits unread one
            // field away. Same precedence rule the Gemini door uses for `blockReason`
            // over `finishReason`: the more specific reason is listed first.
            super::no_content(
                value,
                &[
                    ("refusal", "/choices/0/message/refusal"),
                    ("finish_reason", "/choices/0/finish_reason"),
                ],
            )
        })?;
    Ok(ChatReply {
        content: content.to_string(),
        ..parse_usage(value)
    })
}

/// The usage numbers from a response body (0 when genuinely unreported), with empty
/// content. Wrong-typed counts coerce, see `lenient_token_count` for why zeroing them
/// would silently disable the spend gate.
///
/// This wire nests its cache count **inside** `prompt_tokens`
/// (`prompt_tokens_details.cached_tokens`), which is the exact opposite of Anthropic's
/// layout, where the cache counts sit outside `input_tokens`. Both adapters feed the same
/// two [`ChatReply`] fields, so one of them has to reconcile: the cached portion is split
/// back *out* of the prompt count here, leaving `prompt_tokens` meaning "billed at the full
/// rate" on every wire. Passing the raw number through instead would bill the cached
/// tokens twice, once at full price inside `prompt_tokens`, once again at the cache rate.
///
/// There is no request-side knob to pair with this: caching on this wire is automatic, so
/// [`PromptCache`](super::PromptCache) is correctly a no-op for the adapter and the hits
/// are reported either way.
pub(crate) fn parse_usage(value: &Value) -> ChatReply {
    let reported_prompt = super::lenient_token_count(value.pointer("/usage/prompt_tokens"));
    let cache_read =
        super::lenient_token_count(value.pointer("/usage/prompt_tokens_details/cached_tokens"));
    // Saturating: a gateway that reports more cached tokens than prompt tokens is
    // incoherent, and the floor of zero is the reading that cannot bill negative.
    ChatReply::new("")
        .with_usage(
            reported_prompt.saturating_sub(cache_read),
            super::lenient_token_count(value.pointer("/usage/completion_tokens")),
        )
        .with_cache_tokens(cache_read.min(reported_prompt), 0)
}

/// Normalize a native `tool_calls` reply into the kernel's JSON action shape. A call to
/// `conclude` wins outright (its arguments merge into `{"action":"conclude", …}`); a
/// single function becomes `{"action":"tool", …}`; **multiple parallel calls** become
/// the batch shape `{"action":"tools","calls":[…]}`, the session runs them one at a
/// time. `None` when the reply carries no tool call (plain content passes through).
pub(crate) fn normalize_tool_calls(value: &Value) -> Option<String> {
    let calls = value
        .pointer("/choices/0/message/tool_calls")
        .and_then(Value::as_array)
        .filter(|calls| !calls.is_empty())?;

    let parsed: Vec<(String, Value)> = calls
        .iter()
        .filter_map(|call| {
            let function = call.get("function")?;
            let name = function.get("name").and_then(Value::as_str)?.to_string();
            // Strict OpenAI sends `arguments` as a JSON *string*; several OpenAI-compatible
            // backends (llama.cpp, some vLLM/Ollama tool parsers) send it as a JSON object.
            // Accept both, rather than silently substituting `{}` and calling the tool with
            // empty input.
            let arguments: Value = match function.get("arguments") {
                Some(Value::String(raw)) => serde_json::from_str(raw).unwrap_or_else(|_| json!({})),
                Some(object @ Value::Object(_)) => object.clone(),
                _ => json!({}),
            };
            Some((name, arguments))
        })
        .collect();
    super::calls_to_action(parsed)
}

/// The finish-function spec for native tool-calling: pair it with
/// [`ToolRegistry::native_specs`](crate::tool::ToolRegistry::native_specs) so the model
/// can end the session through the same function interface. `contract` should describe
/// the finish fields (a [`FinishSpec::contract`](crate::protocol::FinishSpec::contract)).
pub fn conclude_function_spec(contract: &str) -> Value {
    conclude_function_spec_with_schema(contract, None)
}

/// [`conclude_function_spec`], with the finish object's JSON Schema when the
/// [`FinishSpec`](crate::protocol::FinishSpec) supplies one.
///
/// `None` gives the unconstrained object above: the contract reaches the model as prose in
/// the description, and a reply that ignores it is caught by
/// [`FinishSpec::validate`](crate::protocol::FinishSpec::validate) at the cost of a repair
/// round. `Some(schema)` puts the constraint on the request, where a vendor that enforces it
/// cannot produce that reply in the first place.
///
/// The contract text stays in the description either way. A schema says which shapes are
/// legal; it does not say what the fields MEAN, and the model needs both.
#[must_use]
pub fn conclude_function_spec_with_schema(contract: &str, schema: Option<Value>) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "conclude",
            "description": format!("Finish with your validated conclusion. Fields: {contract}"),
            "parameters": schema
                .unwrap_or_else(|| json!({ "type": "object", "additionalProperties": true }))
        }
    })
}

/// Extract the delta text from one SSE line of a streamed chat response, folding any
/// usage report into `(prompt, completion)`. `None` for non-delta lines (`[DONE]`,
/// comments, empty keep-alives).
pub(crate) fn parse_sse_line(line: &str, usage: &mut super::StreamTally) -> Option<String> {
    let data = line.strip_prefix("data:")?.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let value: Value = serde_json::from_str(data).ok()?;
    // Before any early return: the frame that states the reason is usually the one carrying
    // no content, so recording it after the content extraction would record nothing.
    // The streamed twin of the refusal read in `parse_chat_response`: a declined reply
    // streams its refusal through `delta.refusal` exactly as an answer streams through
    // `delta.content`, and the final frame still says `finish_reason: stop`.
    usage.note_refusal(&value, "refusal", "/choices/0/delta/refusal");
    usage.note_refusal(&value, "finish_reason", "/choices/0/finish_reason");
    // Fold leniently (wrong-typed counts coerce, matching `parse_usage`), but only from a
    // non-null value: the delta chunks before the final usage frame carry `"usage": null`
    // key-by-key on some backends, and folding that as 0 would wipe a count already seen.
    if let Some(prompt) = value
        .pointer("/usage/prompt_tokens")
        .filter(|count| !count.is_null())
    {
        // Split exactly as `parse_usage` splits it, and for the same reason: this wire
        // nests the cache count INSIDE `prompt_tokens`, so passing the raw number on
        // bills the cached portion twice. The two doors have to agree about one body.
        let reported = super::lenient_token_count(Some(prompt));
        let cached =
            super::lenient_token_count(value.pointer("/usage/prompt_tokens_details/cached_tokens"));
        usage.prompt_tokens = reported.saturating_sub(cached);
        usage.cache_read_tokens = cached.min(reported);
    }
    if let Some(completion) = value
        .pointer("/usage/completion_tokens")
        .filter(|count| !count.is_null())
    {
        usage.completion_tokens = super::lenient_token_count(Some(completion));
    }
    value
        .pointer("/choices/0/delta/content")
        .and_then(Value::as_str)
        .filter(|delta| !delta.is_empty())
        .map(str::to_string)
}

#[async_trait]
impl Provider for OpenAiCompat {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    fn native_tool_names(&self) -> Vec<String> {
        self.native_tools
            .as_deref()
            .map(super::native_spec_names)
            .unwrap_or_default()
    }

    async fn chat(
        &self,
        params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        super::check_attachments(messages)?;
        let mut body = json!({
            "model": params.model,
            "messages": super::openai_messages(messages),
        });
        if let Some(max) = params.max_tokens {
            body["max_tokens"] = json!(max);
        }
        if let Some(specs) = &self.native_tools {
            body["tools"] = json!(specs);
        }
        if let Some(rf) = &self.response_format {
            body["response_format"] = rf.clone();
        }
        super::finalize_body(&mut body, params);
        let url = format!("{}/chat/completions", self.base_url);

        let mut attempt = 0u32;
        let response = loop {
            match self
                .authed(self.client()?.post(&url).json(&body))
                .send()
                .await
            {
                Ok(response) => break response,
                Err(error) => {
                    if attempt >= self.transport_retries {
                        return Err(super::transport_error(&error));
                    }
                    // Capped exponential backoff: 250ms, 500ms, 1s, …
                    tokio::time::sleep(Duration::from_millis(250 << attempt.min(4))).await;
                    attempt += 1;
                }
            }
        };

        if !response.status().is_success() {
            return Err(super::error_from_response(response).await);
        }
        let value = super::read_json_body(response, super::MAX_RESPONSE_BYTES).await?;
        if self.native_tools.is_some()
            && let Some(normalized) = normalize_tool_calls(&value)
        {
            let reply = ChatReply {
                content: normalized,
                ..parse_usage(&value)
            };
            return Ok(self.attribute(reply, &value, params));
        }
        let reply = parse_chat_response(&value)?;
        Ok(self.attribute(reply, &value, params))
    }

    /// True incremental SSE deltas. In native-tools mode tool-call deltas are
    /// fragmentary, so this falls back to one complete reply through the callback.
    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        if self.native_tools.is_some() {
            let reply = self.chat(params, messages).await?;
            on_delta(&reply.content);
            return Ok(reply);
        }
        match self.chat_streamed_inner(params, messages, on_delta).await {
            Ok(reply) => Ok(reply),
            // A streamed body that drops mid-read at the transport layer is common with "thinking"
            // models (e.g. qwen3 via Ollama): their long reasoning phase streams no `content` deltas
            // and the chunked read can fail with "error decoding response body", which would kill the
            // whole agentic loop. Fall back once to a single-shot non-streaming read, it pulls the
            // complete body at once and returns the final content. Re-emitting the reply through the
            // delta sink is safe: the runner treats the returned `ChatReply.content` as authoritative
            // and uses deltas only for live display, so no content is double-counted.
            Err(ProviderError::Transport(_)) => {
                let reply = self.chat(params, messages).await?;
                on_delta(&reply.content);
                Ok(reply)
            }
            Err(other) => Err(other),
        }
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        let url = format!("{}/models", self.base_url);
        let response = self
            .authed(self.client()?.get(&url))
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
        if !response.status().is_success() {
            // No /models listing is a degrade, not an error.
            return Ok(Vec::new());
        }
        let value = super::read_json_body(response, super::MAX_RESPONSE_BYTES).await?;
        let mut models: Vec<String> = value
            .get("data")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        models.sort();
        models.dedup();
        Ok(models)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::testing::{MockResponse, MockServer};

    #[test]
    fn chat_responses_parse_content_and_usage() {
        let value = json!({
            "choices": [{ "message": { "content": "{\"action\":\"conclude\"}" } }],
            "usage": { "prompt_tokens": 120, "completion_tokens": 34 },
        });
        let reply = parse_chat_response(&value).unwrap();
        assert_eq!(reply.content, "{\"action\":\"conclude\"}");
        assert_eq!(reply.prompt_tokens, 120);
        assert_eq!(reply.completion_tokens, 34);
    }

    #[test]
    fn cached_prompt_tokens_are_split_out_of_the_count_that_already_contains_them() {
        // The wire asymmetry this exists for: THIS wire nests `cached_tokens` INSIDE
        // `prompt_tokens`, while Anthropic reports its cache counts OUTSIDE
        // `input_tokens`. Both feed the same two ChatReply fields, so if this adapter
        // passed 1,000 through unchanged the session would bill the 800 cached tokens
        // twice, once at the full prompt rate, once again at the cache rate, and a
        // cache would make a run cost MORE than not having one.
        let value = json!({
            "choices": [{ "message": { "content": "answer" } }],
            "usage": {
                "prompt_tokens": 1_000,
                "completion_tokens": 40,
                "prompt_tokens_details": { "cached_tokens": 800 },
            },
        });
        let reply = parse_chat_response(&value).unwrap();
        assert_eq!(reply.prompt_tokens, 200, "only the uncached remainder");
        assert_eq!(reply.cache_read_tokens, 800);
        assert_eq!(
            reply.cache_write_tokens, 0,
            "this wire never reports writes"
        );
        assert_eq!(
            reply.prompt_tokens + reply.cache_read_tokens,
            1_000,
            "the split must conserve the total the endpoint reported"
        );
    }

    #[test]
    fn an_incoherent_cache_count_cannot_bill_more_than_the_endpoint_reported() {
        // A gateway reporting more cached tokens than prompt tokens is nonsense, but it
        // must not produce a count that exceeds the reported total, the saturating floor
        // and the clamp are what keep the split conserving.
        let reply = parse_chat_response(&json!({
            "choices": [{ "message": { "content": "answer" } }],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 1,
                "prompt_tokens_details": { "cached_tokens": 4_000 },
            },
        }))
        .unwrap();
        assert_eq!(reply.prompt_tokens, 0);
        assert_eq!(reply.cache_read_tokens, 10, "clamped to what was reported");
    }

    #[test]
    fn a_response_without_cache_details_is_read_exactly_as_before() {
        let reply = parse_chat_response(&json!({
            "choices": [{ "message": { "content": "answer" } }],
            "usage": { "prompt_tokens": 120, "completion_tokens": 34 },
        }))
        .unwrap();
        assert_eq!(reply.prompt_tokens, 120, "no details = nothing split out");
        assert_eq!(reply.cache_read_tokens, 0);
    }

    #[test]
    fn usage_reported_in_the_wrong_json_type_is_not_silently_charged_as_zero() {
        // Several proxy gateways stringify token counts and at least one llama.cpp
        // server build sends them as floats. `as_u64` alone read every such round as 0
        // tokens, silently disabling max_total_tokens and max_cost_micros, the spend
        // gate, on exactly the loose backends this adapter targets. (Azure shares this
        // parser, so this test covers that wire too.)
        let reply = parse_usage(&json!({
            "usage": { "prompt_tokens": "120", "completion_tokens": 34.0 }
        }));
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (120, 34));

        // A negative clamps to 0 and a null stays 0, absent-or-broken is the honest
        // "unreported", never a magnitude nobody reported.
        let reply = parse_usage(&json!({
            "usage": { "prompt_tokens": -5, "completion_tokens": null }
        }));
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (0, 0));

        // The streamed path folds with the same leniency…
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_sse_line(
                r#"data: {"choices":[{"delta":{}}],"usage":{"prompt_tokens":"9","completion_tokens":4.0}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (9, 4));
        // …and a null-usage frame, routine between delta chunks on this wire, must
        // never wipe a count already folded.
        assert_eq!(
            parse_sse_line(
                r#"data: {"choices":[{"delta":{}}],"usage":{"prompt_tokens":null,"completion_tokens":null}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!(
            (usage.prompt_tokens, usage.completion_tokens),
            (9, 4),
            "a null frame zeroed folded counts"
        );
    }

    #[test]
    fn the_models_own_refusal_outranks_a_finish_reason_that_says_nothing() {
        // The vendor's reference lists `message.refusal` beside `message.content`: "the
        // refusal message generated by the model when it declines to fulfill a request".
        // What makes it easy to miss is the rest of the frame, the model DECLINED, and
        // `finish_reason` still says `stop`, because the completion itself finished normally.
        //
        // So the door above reported `finish_reason=stop` as the explanation for producing
        // nothing, which is not an explanation, while the sentence explaining the decline sat
        // one field away and was never read. The two other adapters both read every reason
        // their wire states; this one read one of two.
        let declined = parse_chat_response(&json!({
            "choices": [{
                "finish_reason": "stop",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "refusal": "I'm sorry, I cannot assist with that request.",
                },
            }],
        }));
        assert!(
            matches!(&declined, Err(ProviderError::NoContent { reason })
                if reason == "refusal=I'm sorry, I cannot assist with that request."),
            "the model's stated refusal is the reason, not the `stop` beside it: {declined:?}"
        );

        // And the ordering is a preference, not a replacement: a filtered reply that states
        // no refusal still carries the reason it does state.
        let filtered = parse_chat_response(&json!({
            "choices": [{"finish_reason": "content_filter", "message": {"content": null}}]
        }));
        assert!(
            matches!(&filtered, Err(ProviderError::NoContent { reason }) if reason == "finish_reason=content_filter"),
            "{filtered:?}"
        );
    }

    #[test]
    fn a_stated_refusal_is_bounded_and_scrubbed_like_every_other_body_string() {
        // Every other vendor string in this module is a short enum. This one is free text the
        // MODEL wrote, so it arrives with a length nobody upstream bounds and can repeat back
        // whatever the prompt contained. Reading it without treating it as body text would
        // trade one defect for a longer one.
        let key = format!("sk-{}", "live-abcdef0123456789ABCDEF");
        let long = format!("I cannot help. You sent {key}, and {}", "x".repeat(600));
        let declined = parse_chat_response(&json!({
            "choices": [{"message": {"content": null, "refusal": long}}]
        }));
        let ProviderError::NoContent { reason } = declined.expect_err("a refusal is not an answer")
        else {
            panic!("a stated refusal is `NoContent`");
        };
        assert!(
            !reason.contains(&key),
            "a credential echoed back by the model must not survive into an error: {reason}"
        );
        // Pinned to the literal the module's cap is set to, not to the constant. An assertion
        // bounded BY the constant cannot fail when the constant moves, which is the whole
        // failure mode `every_ceiling_constant_is_pinned_to_a_literal` exists to catch.
        assert!(
            reason.chars().count() <= "refusal=".chars().count() + 300,
            "a model-authored reason is capped like every other body string: {} chars",
            reason.chars().count()
        );
    }

    #[test]
    fn an_empty_string_is_the_same_refusal_as_a_missing_one() {
        // The shape that used to get through. `as_str` succeeds on `""`, so a filtered reply
        // arrived as `Ok(content: "")`, a turn the model never produced, reaching a caller
        // as an empty answer with no way to tell it from a real one. Anthropic filters on
        // `!text.is_empty()` and Gemini returns early on it; the streamed path refuses it
        // too. This parser was the only door into the crate that accepted it, and the three
        // siblings agreeing is exactly why nothing noticed.
        let filtered = parse_chat_response(&json!({
            "choices": [{"finish_reason": "content_filter", "message": {"content": ""}}]
        }));
        assert!(
            matches!(&filtered, Err(ProviderError::NoContent { reason }) if reason == "finish_reason=content_filter"),
            "an empty string with a stated reason must carry that reason: {filtered:?}"
        );

        // Empty and no reason stated: `Malformed`, which is what the streamed path answers
        // for the same body. Two paths, one answer.
        assert!(
            matches!(
                parse_chat_response(&json!({"choices": [{"message": {"content": ""}}]})),
                Err(ProviderError::Malformed)
            ),
            "an unexplained empty reply is malformed, as it is on the streamed path"
        );

        // The rule, not only its exception: ordinary content still parses, and whitespace is
        // content. Refusing " " would silently drop a reply the model did produce.
        let real = parse_chat_response(&json!({
            "choices": [{"message": {"content": " "}}]
        }))
        .expect("whitespace is a reply the model produced");
        assert_eq!(real.content, " ");
    }

    #[test]
    fn missing_content_is_malformed_and_missing_usage_degrades_to_zero() {
        // An empty `choices` array states no reason, so it stays `Malformed`. There is
        // nothing to tell an operator that they could act on.
        assert!(matches!(
            parse_chat_response(&json!({"choices": []})),
            Err(ProviderError::Malformed)
        ));
        // A filtered answer DOES state one, and it must reach the caller.
        let filtered = parse_chat_response(&json!({
            "choices": [{"finish_reason": "content_filter", "message": {"content": null}}]
        }));
        assert!(
            matches!(&filtered, Err(ProviderError::NoContent { reason }) if reason == "finish_reason=content_filter"),
            "{filtered:?}"
        );
        let reply =
            parse_chat_response(&json!({"choices": [{"message": {"content": "ok"}}]})).unwrap();
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (0, 0));
    }

    #[test]
    fn native_tool_calls_normalize_into_the_json_action_shape() {
        let tool_call = json!({
            "choices": [{ "message": { "tool_calls": [{ "function": {
                "name": "rule_history",
                "arguments": "{\"rule_id\":\"r1\"}"
            }}]}}]
        });
        let normalized: Value =
            serde_json::from_str(&normalize_tool_calls(&tool_call).unwrap()).unwrap();
        assert_eq!(
            normalized,
            json!({ "action": "tool", "tool": "rule_history", "input": { "rule_id": "r1" } })
        );

        let conclude = json!({
            "choices": [{ "message": { "tool_calls": [{ "function": {
                "name": "conclude",
                "arguments": "{\"verdict\":\"false_positive\",\"confidence\":0.9,\"summary\":\"benign\"}"
            }}]}}]
        });
        let normalized: Value =
            serde_json::from_str(&normalize_tool_calls(&conclude).unwrap()).unwrap();
        assert_eq!(normalized.get("action"), Some(&json!("conclude")));
        assert_eq!(normalized.get("verdict"), Some(&json!("false_positive")));

        // Plain content replies are not tool calls.
        assert!(normalize_tool_calls(&json!({"choices":[{"message":{"content":"hi"}}]})).is_none());

        // Multiple parallel calls normalize into the batch shape.
        let parallel = json!({
            "choices": [{ "message": { "tool_calls": [
                { "function": { "name": "a", "arguments": "{\"x\":1}" } },
                { "function": { "name": "b", "arguments": "{\"y\":2}" } },
            ]}}]
        });
        let normalized: Value =
            serde_json::from_str(&normalize_tool_calls(&parallel).unwrap()).unwrap();
        assert_eq!(normalized.get("action"), Some(&json!("tools")));
        assert_eq!(normalized.pointer("/calls/1/tool"), Some(&json!("b")));

        // A conclude among parallel calls wins outright.
        let mixed = json!({
            "choices": [{ "message": { "tool_calls": [
                { "function": { "name": "a", "arguments": "{}" } },
                { "function": { "name": "conclude", "arguments": "{\"verdict\":\"good\"}" } },
            ]}}]
        });
        let normalized: Value =
            serde_json::from_str(&normalize_tool_calls(&mixed).unwrap()).unwrap();
        assert_eq!(normalized.get("action"), Some(&json!("conclude")));
        assert_eq!(normalized.get("verdict"), Some(&json!("good")));
    }

    #[test]
    fn sse_lines_yield_deltas_and_fold_usage() {
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_sse_line(
                r#"data: {"choices":[{"delta":{"content":"Hel"}}]}"#,
                &mut usage
            ),
            Some("Hel".to_string())
        );
        assert_eq!(
            parse_sse_line(
                r#"data: {"choices":[{"delta":{}}],"usage":{"prompt_tokens":9,"completion_tokens":4}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (9, 4));
        assert_eq!(parse_sse_line("data: [DONE]", &mut usage), None);
        assert_eq!(parse_sse_line(": keep-alive comment", &mut usage), None);
        assert_eq!(parse_sse_line("", &mut usage), None);
    }

    #[test]
    fn tool_call_arguments_are_accepted_as_a_json_object_not_only_as_a_string() {
        // Strict OpenAI sends `arguments` as a JSON string, but llama.cpp and several
        // vLLM/Ollama tool parsers send it as an object. Substituting `{}` for those
        // would call the tool with empty input, a confidently wrong answer instead of a
        // visible failure.
        let object_arguments = json!({
            "choices": [{ "message": { "tool_calls": [{ "function": {
                "name": "rule_history",
                "arguments": { "rule_id": "r1" }
            }}]}}]
        });
        let normalized: Value =
            serde_json::from_str(&normalize_tool_calls(&object_arguments).unwrap()).unwrap();
        assert_eq!(
            normalized,
            json!({ "action": "tool", "tool": "rule_history", "input": { "rule_id": "r1" } })
        );

        // A call with no `arguments` key at all is still a call, with empty input.
        let no_arguments = json!({
            "choices": [{ "message": { "tool_calls": [{ "function": { "name": "ping" } }] } }]
        });
        let normalized: Value =
            serde_json::from_str(&normalize_tool_calls(&no_arguments).unwrap()).unwrap();
        assert_eq!(
            normalized,
            json!({ "action": "tool", "tool": "ping", "input": {} })
        );

        // Unparseable argument text degrades to empty input rather than dropping the
        // call and leaving the model with no acknowledgement of what it asked for.
        let broken = json!({
            "choices": [{ "message": { "tool_calls": [{ "function": {
                "name": "ping", "arguments": "{not json"
            }}]}}]
        });
        let normalized: Value =
            serde_json::from_str(&normalize_tool_calls(&broken).unwrap()).unwrap();
        assert_eq!(normalized["input"], json!({}));

        // An empty `tool_calls` array is not a tool call.
        assert!(
            normalize_tool_calls(&json!({"choices":[{"message":{"tool_calls":[]}}]})).is_none()
        );
        // Nor is one whose only entry carries no `function` object.
        assert!(
            normalize_tool_calls(&json!({"choices":[{"message":{"tool_calls":[{"id":"1"}]}}]}))
                .is_none()
        );
    }

    #[test]
    fn the_conclude_function_spec_carries_the_finish_contract_into_the_tool_schema() {
        // In native-tools mode the model can only end the session by calling this
        // function, so the finish contract has to travel with it, otherwise the model is
        // asked to conclude without ever being told what a valid conclusion contains.
        let spec =
            conclude_function_spec("\"verdict\": \"benign|malicious\", \"summary\": \"<text>\"");
        assert_eq!(spec["type"], json!("function"));
        assert_eq!(spec["function"]["name"], json!("conclude"));
        let description = spec["function"]["description"].as_str().unwrap();
        assert!(
            description.contains("verdict"),
            "description: {description}"
        );
        assert!(
            description.contains("summary"),
            "description: {description}"
        );
        // Conclusions carry whatever fields the FinishSpec defines, so the parameter
        // object must stay open, a closed schema would reject every real conclusion.
        assert_eq!(
            spec["function"]["parameters"]["additionalProperties"],
            json!(true)
        );
    }

    #[test]
    fn json_mode_requires_the_action_field_rather_than_merely_asking_for_an_object() {
        // Plain JSON mode only guarantees *an* object: a weak local model can answer
        // {"reasoning": "..."} with no `action`, which the protocol rejects and the loop
        // then has to spend a repair strike on. Requiring `action` removes that class.
        let adapter = OpenAiCompat::new("http://127.0.0.1:1", None).with_json_mode();
        let format = adapter.response_format.expect("json mode sets a format");
        assert_eq!(format["type"], json!("json_schema"));
        assert_eq!(
            format["json_schema"]["schema"]["required"],
            json!(["action"])
        );
        // `conclude` replies carry spec-defined extra fields, so the schema stays open.
        assert_eq!(
            format["json_schema"]["schema"]["additionalProperties"],
            json!(true)
        );
        // An adapter with no json mode leaves output unconstrained.
        assert!(
            OpenAiCompat::new("http://127.0.0.1:1", None)
                .response_format
                .is_none()
        );
    }

    // ---- transport tests: a real client against a real socket ----

    /// The params every transport test posts unless it needs something specific.
    #[tokio::test]
    async fn a_filtered_stream_names_the_reason_rather_than_calling_the_body_broken() {
        // The streamed twin of `an_empty_string_is_the_same_refusal_as_a_missing_one`. Both
        // doors now refuse an empty reply; this is about what they SAY. The SSE parsers kept
        // only content and usage, so a content-filtered stream could answer nothing but
        // `Malformed`, "your body was broken" for a body that was fine and a vendor that had
        // stated exactly why it declined. The comment at the refusal used to explain that
        // absence rather than close it.
        let server = MockServer::with(MockResponse::sse(
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}

data: [DONE]

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let outcome = OpenAiCompat::new(server.base_url(), None)
            .chat_streamed(&params(), &transcript(), &mut sink)
            .await;
        assert!(
            matches!(&outcome, Err(ProviderError::NoContent { reason }) if reason == "finish_reason=content_filter"),
            "a filtered stream must carry the vendor's reason: {outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_declined_stream_carries_what_the_model_said_rather_than_the_stop_beside_it() {
        // The streamed twin of `the_models_own_refusal_outranks_a_finish_reason_that_says
        // _nothing`. A declined reply streams its refusal through `delta.refusal` exactly as
        // an answer streams through `delta.content`, and the closing frame still reports a
        // normal `stop`, so a parser reading only `finish_reason` ends a refused stream by
        // announcing that it finished.
        //
        // The non-streamed door and this one are the pair this crate keeps finding on the
        // wrong side of: one fixed, one left, with no test naming the difference.
        let server = MockServer::with(MockResponse::sse(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"refusal\":\"I can't help with that.\"}}]}

data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}

data: [DONE]

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let outcome = OpenAiCompat::new(server.base_url(), None)
            .chat_streamed(&params(), &transcript(), &mut sink)
            .await;
        assert!(
            matches!(&outcome, Err(ProviderError::NoContent { reason })
                if reason == "refusal=I can't help with that."),
            "a declined stream must say what the model said, not that it stopped: {outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_streamed_reply_reports_its_cache_traffic_like_the_door_beside_it() {
        // The non-streamed door split the cached portion back out of `prompt_tokens` and
        // reported it; the streamed door read `prompt_tokens` raw and reported no cache at
        // all. So one response cost two different amounts depending on which door read it,
        // and the streamed reading billed the cached tokens at the full rate, on the path
        // where a long cached prefix is most of the request.
        let server = MockServer::with(MockResponse::sse(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}

data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":7,\"prompt_tokens_details\":{\"cached_tokens\":900}}}

data: [DONE]

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let streamed = OpenAiCompat::new(server.base_url(), None)
            .chat_streamed(&params(), &transcript(), &mut sink)
            .await
            .expect("the stream produced content");

        // The same body through the other door, so the agreement is asserted rather than
        // assumed, two numbers written twice is how they drift.
        let single = parse_chat_response(&json!({
            "choices": [{"message": {"content": "hi"}}],
            "usage": {
                "prompt_tokens": 1_000,
                "completion_tokens": 7,
                "prompt_tokens_details": {"cached_tokens": 900},
            },
        }))
        .expect("a body with content");

        assert_eq!(
            (
                streamed.prompt_tokens,
                streamed.completion_tokens,
                streamed.cache_read_tokens
            ),
            (100, 7, 900)
        );
        assert_eq!(
            (
                streamed.prompt_tokens,
                streamed.completion_tokens,
                streamed.cache_read_tokens
            ),
            (
                single.prompt_tokens,
                single.completion_tokens,
                single.cache_read_tokens
            ),
            "the two doors must reach the same numbers for the same response"
        );
    }

    #[tokio::test]
    async fn an_empty_stream_that_states_nothing_is_still_malformed() {
        // The rule, not only its exception. `NoContent` exists to carry an explanation; a
        // stream that gives none is indistinguishable from a broken body and is reported as
        // one, exactly as `no_content` does on the non-streamed side.
        let server = MockServer::with(MockResponse::sse(
            "data: [DONE]

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let outcome = OpenAiCompat::new(server.base_url(), None)
            .chat_streamed(&params(), &transcript(), &mut sink)
            .await;
        assert!(
            matches!(&outcome, Err(ProviderError::Malformed)),
            "an unexplained empty stream states nothing an operator could act on: {outcome:?}"
        );
    }

    fn params() -> ChatParams {
        ChatParams::new("gpt-4o")
    }

    /// A two-message transcript, so the wire shape carries more than one role.
    fn transcript() -> Vec<Message> {
        vec![
            Message::system("You answer questions about the sky."),
            Message::user("Why is the sky blue?"),
        ]
    }

    #[tokio::test]
    async fn the_bearer_header_is_sent_only_when_a_key_is_actually_present() {
        // Keyless local endpoints (Ollama, llama.cpp, LM Studio) are a first-class case.
        // An invented Authorization header would be a credential-shaped string on the
        // wire that nobody issued, and several of those servers reject it outright.
        let server = MockServer::start(vec![
            MockResponse::json(r#"{"choices":[{"message":{"content":"a"}}]}"#),
            MockResponse::json(r#"{"choices":[{"message":{"content":"b"}}]}"#),
        ])
        .await;

        OpenAiCompat::new(server.base_url(), Some("sk-test-not-a-real-key".into()))
            .chat(&params(), &transcript())
            .await
            .unwrap();
        OpenAiCompat::new(server.base_url(), None)
            .chat(&params(), &transcript())
            .await
            .unwrap();

        let requests = server.requests();
        assert_eq!(
            requests[0].header("authorization"),
            Some("Bearer sk-test-not-a-real-key")
        );
        assert!(
            requests[1].header("authorization").is_none(),
            "a keyless adapter must not invent an Authorization header"
        );
        // The request is the OpenAI chat-completions shape, transcript order preserved.
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/chat/completions");
        let sent = requests[0].json();
        assert_eq!(sent["model"], json!("gpt-4o"));
        assert_eq!(sent["messages"][0]["role"], json!("system"));
        assert_eq!(
            sent["messages"][1]["content"],
            json!("Why is the sky blue?")
        );
        // Nothing was asked for that was not configured.
        assert!(sent.get("max_tokens").is_none());
        assert!(sent.get("tools").is_none());
        assert!(sent.get("response_format").is_none());
    }

    #[tokio::test]
    async fn a_429_with_a_retry_after_header_becomes_rate_limiting_with_the_parsed_delay() {
        // A retry layer that invents its own delay hammers an endpoint that already said
        // how long to wait, which is how a soft rate limit turns into a hard ban.
        let server = MockServer::with(
            MockResponse::status(
                429,
                r#"{"error":{"message":"rate limit reached for gpt-4o"}}"#,
            )
            .header("retry-after", "7"),
        )
        .await;
        let error = OpenAiCompat::new(server.base_url(), None)
            .chat(&params(), &transcript())
            .await
            .unwrap_err();

        match &error {
            ProviderError::RateLimited { retry_after, body } => {
                assert_eq!(*retry_after, Some(Duration::from_secs(7)));
                assert!(body.contains("rate limit reached"), "body: {body}");
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }
        assert!(error.is_retryable());
        assert_eq!(error.retry_after(), Some(Duration::from_secs(7)));
    }

    #[tokio::test]
    async fn an_error_body_that_echoes_the_credential_comes_back_scrubbed() {
        // Endpoints echo the failed Authorization header into their 401 payloads, and
        // consumers log ProviderError. Removing the scrub in `error_from_response` puts a
        // live key into every caller's log, this test is the tripwire for that.
        let credential = "sk-live-9f3ba1c07de44f2eb8c5a6d21740bb93";
        let server = MockServer::with(MockResponse::status(
            401,
            format!(
                r#"{{"error":{{"message":"Incorrect API key provided: Bearer {credential}","type":"invalid_request_error"}}}}"#
            ),
        ))
        .await;
        let error = OpenAiCompat::new(server.base_url(), Some(credential.into()))
            .chat(&params(), &transcript())
            .await
            .unwrap_err();

        match &error {
            ProviderError::Status { status, body } => {
                assert_eq!(*status, 401);
                assert!(!body.contains(credential), "credential survived: {body}");
                assert!(!body.contains("sk-live"), "key prefix survived: {body}");
                // The operator still gets the real upstream diagnosis.
                assert!(
                    body.contains("Incorrect API key provided"),
                    "diagnostic lost: {body}"
                );
            }
            other => panic!("expected Status, got {other:?}"),
        }
        // A 401 is a request the endpoint will refuse identically forever.
        assert!(!error.is_retryable());
        assert_eq!(error.retry_after(), None);
    }

    #[tokio::test]
    async fn a_reply_reports_the_model_the_endpoint_served_falling_back_to_the_requested_id() {
        // A gateway silently remaps a deprecated id and a pool answers from whichever
        // deployment was warm. The run record is the oracle for what ran; configuration
        // is not, so the reported id wins over the requested one whenever it exists.
        let server = MockServer::start(vec![
            MockResponse::json(
                r#"{"choices":[{"message":{"content":"a"}}],"model":"gpt-4o-2024-11-20"}"#,
            ),
            MockResponse::json(r#"{"choices":[{"message":{"content":"b"}}]}"#),
        ])
        .await;
        let adapter = OpenAiCompat::new(format!("{}/", server.base_url()), None);
        assert_eq!(adapter.id(), PROVIDER_ID);
        // A trailing slash would otherwise produce `//chat/completions`.
        assert_eq!(adapter.base_url(), server.base_url());

        let remapped = adapter.chat(&params(), &transcript()).await.unwrap();
        assert_eq!(remapped.model, "gpt-4o-2024-11-20");
        assert_eq!(remapped.provider, PROVIDER_ID);

        let silent = adapter.chat(&params(), &transcript()).await.unwrap();
        assert_eq!(
            silent.model, "gpt-4o",
            "an endpoint that reports no model falls back to the requested id"
        );
    }

    #[tokio::test]
    async fn streamed_deltas_arrive_in_order_and_the_final_usage_chunk_is_folded_in() {
        // Without `stream_options.include_usage` an OpenAI-compatible server reports zero
        // tokens for a streamed call, and a session that cannot see its spend cannot
        // enforce a token ceiling.
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Because \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"air \"}}]}\n\n",
            ": keep-alive\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"scatters.\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":41,\"completion_tokens\":9}}\n\n",
            "data: [DONE]\n\n",
        );
        let server = MockServer::with(MockResponse::sse(body)).await;
        let adapter = OpenAiCompat::new(server.base_url(), None);

        let mut deltas: Vec<String> = Vec::new();
        let mut sink = |delta: &str| deltas.push(delta.to_string());
        let reply = adapter
            .chat_streamed(&params(), &transcript(), &mut sink)
            .await
            .unwrap();

        assert_eq!(deltas, ["Because ", "air ", "scatters."]);
        assert_eq!(reply.content, "Because air scatters.");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (41, 9));
        assert_eq!(reply.provider, PROVIDER_ID);
        // A streamed body carries no top-level `model`, so the requested id is the only
        // honest answer available here.
        assert_eq!(reply.model, "gpt-4o");

        let sent = server.first_request().json();
        assert_eq!(sent["stream"], json!(true));
        assert_eq!(sent["stream_options"]["include_usage"], json!(true));
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_streamed_request_carries_the_json_schema_and_the_completion_cap() {
        // The constraints that make weak local models usable have to reach the wire on
        // the STREAMED path too, not only on the plain one, the agentic loop streams.
        let server = MockServer::with(MockResponse::sse(
            "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"action\\\":\\\"conclude\\\"}\"}}]}\n\n",
        ))
        .await;
        let adapter = OpenAiCompat::new(server.base_url(), None).with_json_mode();
        let params = ChatParams::new("qwen3:8b")
            .with_temperature(0.0)
            .with_max_tokens(512);

        let mut sink = |_: &str| {};
        let reply = adapter
            .chat_streamed(&params, &transcript(), &mut sink)
            .await
            .unwrap();
        assert_eq!(reply.content, "{\"action\":\"conclude\"}");

        let sent = server.first_request().json();
        assert_eq!(sent["response_format"]["type"], json!("json_schema"));
        assert_eq!(
            sent["response_format"]["json_schema"]["schema"]["required"],
            json!(["action"])
        );
        assert_eq!(sent["max_tokens"], json!(512));
        assert_eq!(sent["temperature"], json!(0.0));
        assert_eq!(sent["model"], json!("qwen3:8b"));
    }

    #[tokio::test]
    async fn a_mid_stream_truncation_falls_back_to_exactly_one_non_streaming_read() {
        // "Thinking" models (qwen3 via Ollama) stream a long reasoning phase emitting no
        // content deltas, and the chunked read can die with "error decoding response
        // body". Without this fallback that transport fault kills the whole agentic loop.
        let server = MockServer::start(vec![
            MockResponse::sse("data: {\"choices\":[{\"delta\":{\"content\":\"lost\"}}]}\n\n")
                .truncated_after(6),
            MockResponse::json(
                r#"{"choices":[{"message":{"content":"the complete answer"}}],"usage":{"prompt_tokens":7,"completion_tokens":3},"model":"qwen3:8b"}"#,
            ),
        ])
        .await;
        let adapter = OpenAiCompat::new(server.base_url(), None);

        let mut deltas: Vec<String> = Vec::new();
        let mut sink = |delta: &str| deltas.push(delta.to_string());
        let reply = adapter
            .chat_streamed(&ChatParams::new("qwen3:8b"), &transcript(), &mut sink)
            .await
            .unwrap();

        assert_eq!(reply.content, "the complete answer");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (7, 3));
        // The connection died before any complete SSE line, so the only delta is the
        // re-emitted whole reply, the runner treats ChatReply.content as authoritative
        // and uses deltas only for live display, so nothing is double-counted.
        assert_eq!(deltas, ["the complete answer"]);

        let requests = server.requests();
        assert_eq!(requests.len(), 2, "the fallback is exactly one extra call");
        assert_eq!(requests[0].json()["stream"], json!(true));
        assert!(
            requests[1].json().get("stream").is_none(),
            "the fallback must be a plain non-streaming read"
        );
    }

    #[tokio::test]
    async fn a_streamed_call_refused_with_a_status_is_not_retried_as_a_plain_read() {
        // Only a transport fault earns the single-shot fallback. Re-issuing a request the
        // endpoint already refused doubles the cost of every hard failure and delays the
        // real error by a full round trip.
        let server = MockServer::with(MockResponse::status(
            400,
            r#"{"error":{"message":"model not found"}}"#,
        ))
        .await;
        let mut deltas: Vec<String> = Vec::new();
        let mut sink = |delta: &str| deltas.push(delta.to_string());
        let error = OpenAiCompat::new(server.base_url(), None)
            .chat_streamed(&params(), &transcript(), &mut sink)
            .await
            .unwrap_err();

        match &error {
            ProviderError::Status { status, body } => {
                assert_eq!(*status, 400);
                assert!(body.contains("model not found"), "body: {body}");
            }
            other => panic!("expected Status, got {other:?}"),
        }
        assert!(deltas.is_empty(), "a refused call emits no deltas");
        assert_eq!(server.requests().len(), 1, "a 400 must not be re-sent");
    }

    #[tokio::test]
    async fn a_tool_call_carrying_empty_content_is_a_call_not_a_refusal() {
        // The case that makes the empty-content refusal safe. Real OpenAI sends
        // `"content": null` beside `tool_calls`, and several compatible servers send `""`.
        // Both adapters normalize tool calls BEFORE the parser that refuses empty content,
        // so such a reply never reaches it, but that is an ordering, and an ordering is a
        // structure that holds today rather than a property anything asks about. Reorder
        // those two blocks and native tool calling breaks with a `Malformed` that names
        // nothing; the wire test above would not notice, because its payload omits
        // `content` altogether.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"finish_reason":"tool_calls","message":{"content":"","tool_calls":[{"function":{"name":"rule_history","arguments":"{\"rule_id\":\"r1\"}"}}]}}],"usage":{"prompt_tokens":88,"completion_tokens":12}}"#,
        ))
        .await;
        let adapter = OpenAiCompat::new(server.base_url(), None)
            .with_native_tools(vec![conclude_function_spec("\"verdict\": \"<one of …>\"")]);

        let reply = adapter
            .chat(&params(), &transcript())
            .await
            .expect("a tool call is a reply, even with no text beside it");
        let action: Value = serde_json::from_str(&reply.content)
            .expect("the call normalizes to the crate's action shape");
        assert_eq!(
            action,
            json!({"action":"tool","tool":"rule_history","input":{"rule_id":"r1"}}),
            "the empty string beside the call must not change what the call means"
        );
    }

    #[tokio::test]
    async fn native_tools_mode_bypasses_streaming_and_normalizes_the_tool_call() {
        // Streamed tool-call deltas are fragmentary, reassembling them is a second
        // parser with its own failure modes, so this mode takes one complete reply and
        // re-emits it through the delta sink instead.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"tool_calls":[{"function":{"name":"rule_history","arguments":"{\"rule_id\":\"r1\"}"}}]}}],"usage":{"prompt_tokens":88,"completion_tokens":12},"model":"gpt-4o-2024-11-20"}"#,
        ))
        .await;
        let adapter = OpenAiCompat::new(server.base_url(), None)
            .with_native_tools(vec![conclude_function_spec("\"verdict\": \"<one of …>\"")]);

        let mut deltas: Vec<String> = Vec::new();
        let mut sink = |delta: &str| deltas.push(delta.to_string());
        let reply = adapter
            .chat_streamed(&params(), &transcript(), &mut sink)
            .await
            .unwrap();

        // A native function call arrives at the kernel in the same JSON action shape as
        // a text-protocol reply, so the session and protocol stay unchanged.
        let action: Value = serde_json::from_str(&reply.content).unwrap();
        assert_eq!(
            action,
            json!({"action":"tool","tool":"rule_history","input":{"rule_id":"r1"}})
        );
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (88, 12));
        assert_eq!(reply.model, "gpt-4o-2024-11-20");
        assert_eq!(reply.provider, PROVIDER_ID);
        assert_eq!(deltas, std::slice::from_ref(&reply.content));

        let sent = server.first_request().json();
        assert!(
            sent.get("stream").is_none(),
            "native-tools mode must not open a stream"
        );
        assert_eq!(sent["tools"][0]["function"]["name"], json!("conclude"));
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_native_tools_reply_with_plain_content_still_passes_through() {
        // A model in native-tools mode can answer in prose (a refusal, a clarification).
        // Treating that as "no reply" would lose the message the operator needs to see.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"I cannot help with that."}}]}"#,
        ))
        .await;
        let reply = OpenAiCompat::new(server.base_url(), None)
            .with_native_tools(vec![conclude_function_spec("\"verdict\": \"<v>\"")])
            .chat(
                &ChatParams::new("gpt-4o").with_max_tokens(256),
                &transcript(),
            )
            .await
            .unwrap();
        assert_eq!(reply.content, "I cannot help with that.");

        // The per-completion cap and the tool specs both have to reach the plain
        // (non-streamed) request too, an uncapped call is an unbounded bill.
        let sent = server.first_request().json();
        assert_eq!(sent["max_tokens"], json!(256));
        assert_eq!(sent["tools"][0]["function"]["name"], json!("conclude"));
    }

    #[tokio::test]
    async fn list_models_sorts_and_dedups_and_degrades_to_empty_on_a_non_success_status() {
        // Many local and proxy endpoints expose no /models listing at all. Turning that
        // into an error would make model discovery fail closed on an endpoint that
        // serves completions perfectly well.
        let server = MockServer::start(vec![
            MockResponse::json(
                r#"{"data":[{"id":"zephyr"},{"id":"alpaca"},{"id":"zephyr"},{"name":"no id here"}]}"#,
            ),
            MockResponse::status(404, "not found"),
            MockResponse::json(r#"{"object":"list"}"#),
        ])
        .await;
        let adapter = OpenAiCompat::new(server.base_url(), Some("sk-test-not-a-real-key".into()));

        assert_eq!(adapter.list_models().await.unwrap(), ["alpaca", "zephyr"]);
        assert!(
            adapter.list_models().await.unwrap().is_empty(),
            "a missing listing is a degrade, not an error"
        );
        assert!(
            adapter.list_models().await.unwrap().is_empty(),
            "a listing with no `data` array is empty, not malformed"
        );

        let requests = server.requests();
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].path, "/models");
        // The listing is authenticated too, an unauthenticated GET 401s on real OpenAI,
        // which would look exactly like "this endpoint has no listing".
        assert_eq!(
            requests[0].header("authorization"),
            Some("Bearer sk-test-not-a-real-key")
        );
    }

    #[tokio::test]
    async fn a_body_that_is_not_json_is_malformed_rather_than_a_transport_fault() {
        // Malformed is deliberately NOT retryable: a proxy that answers HTML will answer
        // HTML again, so retrying it burns the session's budget on a fixed failure.
        let server = MockServer::start(vec![
            MockResponse::json("<html>502 from a proxy</html>"),
            MockResponse::json(r#"{"choices":[{"message":{}}]}"#),
            MockResponse::json("<html>502 from a proxy</html>"),
        ])
        .await;
        let adapter = OpenAiCompat::new(server.base_url(), None);

        let error = adapter.chat(&params(), &transcript()).await.unwrap_err();
        assert!(matches!(error, ProviderError::Malformed));
        assert!(!error.is_retryable());

        // Valid JSON carrying no content is NOT malformed: the body is the documented
        // shape and the endpoint is stating a refusal. It must still not read as an empty
        // answer, and it must still not retry, but an operator told "malformed" goes
        // looking for a parser bug instead of a content filter or a token budget.
        assert!(matches!(
            adapter.chat(&params(), &transcript()).await,
            Err(ProviderError::Malformed)
        ));
        assert!(matches!(
            adapter.list_models().await,
            Err(ProviderError::Malformed)
        ));
    }

    /// A listener that accepts, reads whatever the client sent, and hangs up without
    /// answering, how a server dying mid-request looks from the client side. The
    /// returned counter is the number of connections the adapter opened, which is
    /// exactly the number of attempts it made.
    async fn hangup_server() -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral port");
        let address = listener.local_addr().expect("local addr");
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                let mut scratch = [0u8; 4096];
                let _ = stream.read(&mut scratch).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("http://{address}"), attempts)
    }

    #[tokio::test]
    async fn a_transport_failure_is_retried_exactly_the_configured_number_of_times() {
        // A connection that dies mid-run is usually a local server restarting, and
        // giving up on the first fault would abort a session that would have succeeded a
        // moment later. Counting the attempts that actually reached a socket is the
        // proof the loop looped, an elapsed-time measurement is not.
        let (url, attempts) = hangup_server().await;
        let (params, transcript) = (params(), transcript());

        let error = OpenAiCompat::new(url.clone(), None)
            .with_transport_retries(0)
            .chat(&params, &transcript)
            .await
            .unwrap_err();
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        assert!(error.is_retryable());
        assert_eq!(
            attempts.swap(0, Ordering::SeqCst),
            1,
            "zero retries means one and only one attempt"
        );

        let started = Instant::now();
        let error = OpenAiCompat::new(url, None)
            .with_transport_retries(2)
            .chat(&params, &transcript)
            .await
            .unwrap_err();
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            3,
            "two retries means three attempts in total"
        );
        // And the backoff is really slept rather than spun: 250 ms then 500 ms. A busy
        // retry loop would hammer an endpoint that is still coming back up.
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(750),
            "the capped exponential backoff was not slept, took {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn the_request_timeout_override_bounds_a_hung_endpoint() {
        // An endpoint that accepts the connection and then answers nothing is the worst
        // case for an agentic loop: without a bounded timeout the whole session parks for
        // the default two minutes on a single turn.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral port");
        let address = listener.local_addr().expect("local addr");
        let accepted = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream); // hold the socket open and answer nothing
            }
        });

        let adapter = OpenAiCompat::new(format!("http://{address}"), None)
            .with_timeout(Duration::from_millis(200))
            .with_transport_retries(0);

        let started = Instant::now();
        let error = adapter.chat(&params(), &transcript()).await.unwrap_err();
        let elapsed = started.elapsed();

        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        assert!(
            elapsed < Duration::from_secs(30),
            "the 200 ms override did not replace the 120 s default, took {elapsed:?}"
        );

        // Model discovery is bounded by the same timeout, and a hung listing is an
        // honest transport fault, NOT the empty list a 404 legitimately produces.
        // Conflating the two would report "this endpoint has no models" for an endpoint
        // that is merely unreachable.
        let error = adapter.list_models().await.unwrap_err();
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        accepted.abort();
    }

    #[tokio::test]
    async fn an_adapter_whose_client_could_not_be_built_errors_instead_of_panicking() {
        // `reqwest::ClientBuilder::build` is fallible -- a TLS backend that will not
        // initialise -- and this adapter's constructor returns `Self`, so it has nowhere to
        // report that. It used to write `unwrap_or_default()`, which READS as a graceful
        // fallback and is not one: reqwest's `Client::default()` is `Client::new()`, which
        // `expect`s the very builder that just failed. So the crate's answer to an
        // environment it cannot work in was a panic inside someone else's process, in a
        // constructor documented to be infallible, at a site `production_code_cannot_panic`
        // could not see because it cannot know that this type's `Default` panics.
        //
        // The failure is carried to the call now. This test constructs the state the builder
        // would have produced, because nothing in a test can make a real TLS stack fail.
        let adapter = OpenAiCompat {
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: None,
            http: Err("builder exploded https://user:hunter2@proxy.internal/".into()),
            transport_retries: 0,
            native_tools: None,
            response_format: None,
        };
        let error = adapter
            .chat(&ChatParams::new("m"), &[Message::user("go")])
            .await
            .expect_err("a client that does not exist cannot answer");
        let ProviderError::Transport(message) = &error else {
            panic!("expected a transport error, got {error:?}");
        };
        assert!(
            message.contains("builder exploded"),
            "the reason must survive, or an operator cannot act on it: {message}"
        );
        // Routed through `transport_error`, so it is scrubbed like any other transport
        // failure -- the builder's message can name a caller-supplied `base_url`.
        assert!(
            !message.contains("hunter2"),
            "a credential in the builder's own message reached the caller: {message}"
        );
    }
}
