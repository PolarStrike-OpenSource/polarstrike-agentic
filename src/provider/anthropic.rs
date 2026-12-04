//! The Anthropic-native adapter (`POST {base}/v1/messages`): the first transport whose
//! wire shape is NOT the OpenAI one, proving the [`Provider`] abstraction carries. The
//! differences it absorbs: auth via `x-api-key` + `anthropic-version` headers, the
//! system prompt as a top-level `system` parameter (not a message), a REQUIRED
//! `max_tokens`, content-block replies, and `input/output_tokens` usage naming.

use super::BuildHttpClient;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{ChatParams, ChatReply, PromptCache, Provider, ProviderError};
use crate::message::{AttachmentSource, Message, Role};
use crate::secret::SecretString;

/// This adapter's [`Provider::id`].
pub const PROVIDER_ID: &str = "anthropic";

/// The default completion cap when [`ChatParams::max_tokens`] is unset, the Messages
/// API refuses requests without one, so the adapter must always send something.
const DEFAULT_MAX_TOKENS: u64 = 4_096;

/// An Anthropic Messages API endpoint.
///
/// # Examples
///
/// ```
/// use polarstrike_agentic::provider::anthropic::AnthropicNative;
///
/// // The base URL is the host: the adapter appends `/v1/messages` itself.
/// let key = std::env::var("ANTHROPIC_API_KEY").unwrap_or_default();
/// let provider = AnthropicNative::new("https://api.anthropic.com", key);
/// ```
#[derive(Debug, Clone)]
pub struct AnthropicNative {
    base_url: String,
    api_key: SecretString,
    version: String,
    http: Result<reqwest::Client, String>,
    native_tools: Option<Vec<Value>>,
}

impl AnthropicNative {
    /// An adapter for the hosted API (`https://api.anthropic.com`) or a compatible
    /// gateway. The key is required. There is no keyless mode on this wire.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build_http_client();
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: SecretString::new(api_key.into()),
            version: "2023-06-01".to_string(),
            http,
            native_tools: None,
        }
    }

    /// Switch to native tool-calling. Pass the **same** specs used for the OpenAI wire
    /// ([`ToolRegistry::native_specs`](crate::tool::ToolRegistry::native_specs) +
    /// [`conclude_function_spec`](super::openai::conclude_function_spec)); the adapter
    /// converts them to Anthropic's `input_schema` shape and normalizes `tool_use` replies
    /// back into the kernel's one JSON action shape, so the session and protocol are
    /// unchanged and consumers keep a single spec source across providers.
    #[must_use]
    pub fn with_native_tools(mut self, specs: Vec<Value>) -> Self {
        self.native_tools = Some(specs.iter().filter_map(to_anthropic_tool).collect());
        self
    }

    /// Override the `anthropic-version` header.
    #[must_use]
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Override the whole-request timeout (default 120 s). A self-hosted or slow gateway, or a
    /// local reasoning model behind an Anthropic-compatible proxy, can need much longer than the
    /// default before the first token arrives.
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
}

/// Split a kernel transcript into the Messages API shape: system messages concatenate
/// into the top-level `system` string; user/assistant turns become the `messages` array.
pub(crate) fn split_transcript(messages: &[Message]) -> (String, Vec<Value>) {
    let mut system = String::new();
    let mut turns = Vec::new();
    for message in messages {
        match message.role {
            Role::System => {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&message.content);
            }
            Role::User | Role::Assistant => {
                let role = if message.role == Role::User {
                    "user"
                } else {
                    "assistant"
                };
                if message.attachments.is_empty() {
                    turns.push(json!({ "role": role, "content": message.content }));
                } else {
                    turns.push(json!({
                        "role": role,
                        "content": attachment_blocks(message),
                    }));
                }
            }
        }
    }
    (system, turns)
}

/// The content blocks for a message carrying attachments: its text first, then one block
/// per attachment in the `image` shape this wire uses.
///
/// A URL-sourced attachment becomes a `url` source, which asks **Anthropic** to fetch it,
/// see [`AttachmentSource::Url`](crate::message::AttachmentSource::Url) for why that is a
/// different threat model from sending the bytes yourself.
fn attachment_blocks(message: &Message) -> Vec<Value> {
    let mut blocks = Vec::with_capacity(message.attachments.len() + 1);
    if !message.content.is_empty() {
        blocks.push(json!({ "type": "text", "text": message.content }));
    }
    for attachment in &message.attachments {
        let source = match &attachment.source {
            AttachmentSource::Base64(data) => json!({
                "type": "base64",
                "media_type": attachment.media_type,
                "data": data,
            }),
            AttachmentSource::Url(url) => json!({ "type": "url", "url": url }),
        };
        blocks.push(json!({ "type": "image", "source": source }));
    }
    blocks
}

/// Prompt/completion token counts from a Messages API response (0 when genuinely
/// unreported). Wrong-typed counts coerce, a gateway that stringifies them must not
/// silently zero the spend gate.
fn message_usage(value: &Value) -> (u64, u64) {
    (
        super::lenient_token_count(value.pointer("/usage/input_tokens")),
        super::lenient_token_count(value.pointer("/usage/output_tokens")),
    )
}

/// Prompt-cache traffic from a Messages API response, as `(read, written)`.
///
/// These are reported **outside** `input_tokens`, not within it: a round that reads 20,000
/// cached tokens and 30 fresh ones reports `input_tokens: 30`. Reading only
/// [`message_usage`] therefore under-reports a cached run's prompt spend by whatever the
/// cache served, which is the entire point of the cache, and would quietly disable a
/// token ceiling exactly on the runs that consume the most.
fn message_cache_usage(value: &Value) -> (u64, u64) {
    (
        super::lenient_token_count(value.pointer("/usage/cache_read_input_tokens")),
        super::lenient_token_count(value.pointer("/usage/cache_creation_input_tokens")),
    )
}

/// Attach a cache breakpoint to a request body per `cache`.
///
/// The system prompt is rewritten from a bare string into a one-element block array
/// carrying `cache_control`, which is the only shape the Messages API accepts a breakpoint
/// on. Under [`PromptCache::SystemAndTranscript`] the final message's content is given the
/// same treatment, so each round can re-read every round before it.
///
/// Marking the *last* message is what makes a growing transcript cacheable: the breakpoint
/// moves forward with the conversation, and everything before it is the prefix the next
/// round reads back. A breakpoint pinned to a fixed early message would cache only the
/// opening and re-bill the growth, which is the part that actually costs.
fn apply_cache_breakpoints(body: &mut Value, cache: PromptCache) {
    if !cache.is_on() {
        return;
    }
    const CONTROL: fn() -> Value = || json!({ "type": "ephemeral" });
    if let Some(system) = body.get("system").and_then(Value::as_str) {
        body["system"] = json!([{
            "type": "text",
            "text": system,
            "cache_control": CONTROL(),
        }]);
    }
    if cache.marks_transcript()
        && let Some(last) = body
            .get_mut("messages")
            .and_then(Value::as_array_mut)
            .and_then(|turns| turns.last_mut())
        && let Some(text) = last.get("content").and_then(Value::as_str)
    {
        last["content"] = json!([{
            "type": "text",
            "text": text,
            "cache_control": CONTROL(),
        }]);
    }
}

/// Convert an OpenAI-style function spec (`{"function":{name,description,parameters}}`, or a
/// bare `{name,description,parameters}`) into Anthropic's tool shape
/// (`{name, description, input_schema}`), so consumers keep one spec source across providers.
fn to_anthropic_tool(spec: &Value) -> Option<Value> {
    let function = spec.get("function").unwrap_or(spec);
    let name = function.get("name").and_then(Value::as_str)?;
    let description = function
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let input_schema = function
        .get("parameters")
        .cloned()
        .unwrap_or_else(|| json!({ "type": "object" }));
    Some(json!({ "name": name, "description": description, "input_schema": input_schema }))
}

/// Normalize Anthropic `tool_use` content blocks into the kernel's one JSON action shape, or
/// `None` when the reply is plain text (which then parses as a normal conclusion).
pub(crate) fn normalize_tool_use(value: &Value) -> Option<String> {
    let blocks = value.pointer("/content").and_then(Value::as_array)?;
    let parsed: Vec<(String, Value)> = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .filter_map(|block| {
            let name = block.get("name").and_then(Value::as_str)?.to_string();
            let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
            Some((name, input))
        })
        .collect();
    super::calls_to_action(parsed)
}

/// Parse one Anthropic SSE line, folding token usage and returning a text delta when the
/// line carries one. `usage` is `(prompt_tokens, completion_tokens)`. Pure, the wire
/// contract is unit-testable without a network.
pub(crate) fn parse_anthropic_sse_line(
    line: &str,
    usage: &mut super::StreamTally,
) -> Option<String> {
    let data = line.strip_prefix("data:")?.trim();
    if data.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(data).ok()?;
    // `message_delta` carries the stop reason and no text, so this is recorded before the
    // match rather than inside the arm that returns content.
    usage.note_refusal(&value, "stop_reason", "/delta/stop_reason");
    match value.get("type").and_then(Value::as_str) {
        Some("message_start") => {
            // Lenient like `message_usage`, but never folded from a null value, that
            // would wipe a count already seen with 0.
            if let Some(tokens) = value
                .pointer("/message/usage/input_tokens")
                .filter(|count| !count.is_null())
            {
                usage.prompt_tokens = super::lenient_token_count(Some(tokens));
            }
            // Reported OUTSIDE `input_tokens` on this wire, exactly as on the
            // non-streamed door, see `message_cache_usage` for why reading only
            // `input_tokens` under-reports a cached round by whatever the cache served.
            usage.cache_read_tokens =
                super::lenient_token_count(value.pointer("/message/usage/cache_read_input_tokens"));
            usage.cache_write_tokens = super::lenient_token_count(
                value.pointer("/message/usage/cache_creation_input_tokens"),
            );
            None
        }
        // Only `text_delta` is an answer. The vendor documents `thinking_delta` (`thinking`),
        // `input_json_delta` (`partial_json`) and `signature_delta` (`signature`) on this same
        // event, so keying on the `text` field rather than the delta's type is a wider contract
        // than the wire has, and the one it would admit first is the model's private
        // reasoning, streamed live to whatever the caller renders.
        Some("content_block_delta")
            if value.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta") =>
        {
            value
                .pointer("/delta/text")
                .and_then(Value::as_str)
                .map(str::to_string)
        }
        Some("message_delta") => {
            if let Some(tokens) = value
                .pointer("/usage/output_tokens")
                .filter(|count| !count.is_null())
            {
                usage.completion_tokens = super::lenient_token_count(Some(tokens));
            }
            None
        }
        _ => None,
    }
}

/// Parse a Messages API response into a [`ChatReply`]. Pure and unit-tested.
pub(crate) fn parse_messages_response(value: &Value) -> Result<ChatReply, ProviderError> {
    // Concatenate every text block, not just the first, multi-block replies are common and
    // dropping the tail silently truncates the model's output.
    //
    // Selected by block TYPE, not by "has a `text` field". The vendor documents sixteen block
    // types in this array and adds more over time; keying on field presence makes every one of
    // them a candidate for splicing into the model's visible answer the moment it happens to
    // carry that key. Only `text` blocks are an answer. A `thinking` block is the model's
    // private reasoning, a `tool_result` is evidence, neither is something to hand a caller
    // as what the model said, and this crate allow-lists everywhere else.
    //
    // Narrowing is safe in the honest direction: if the filter selects nothing, the reply is
    // refused below with the vendor's own `stop_reason` rather than returned as empty.
    let content = value
        .pointer("/content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .filter(|text| !text.is_empty())
        // A reply with no text blocks is not a broken body: `stop_reason` says why, and
        // `max_tokens` there means the budget was too small to emit anything.
        .ok_or_else(|| super::no_content(value, &[("stop_reason", "/stop_reason")]))?;
    let (prompt_tokens, completion_tokens) = message_usage(value);
    let (cache_read, cache_write) = message_cache_usage(value);
    Ok(ChatReply::new(content)
        .with_usage(prompt_tokens, completion_tokens)
        .with_cache_tokens(cache_read, cache_write))
}

#[async_trait]
impl Provider for AnthropicNative {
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
        let (system, turns) = split_transcript(messages);
        let mut body = json!({
            "model": params.model,
            "max_tokens": params.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            "messages": turns,
        });
        if !system.is_empty() {
            body["system"] = json!(system);
        }
        apply_cache_breakpoints(&mut body, params.prompt_cache);
        super::finalize_body(&mut body, params);
        if let Some(tools) = &self.native_tools {
            body["tools"] = json!(tools);
        }
        let url = format!("{}/v1/messages", self.base_url);
        let response = self
            .client()?
            .post(&url)
            .header("x-api-key", self.api_key.expose())
            .header("anthropic-version", &self.version)
            .json(&body)
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
        if !response.status().is_success() {
            return Err(super::error_from_response(response).await);
        }
        let value = super::read_json_body(response, super::MAX_RESPONSE_BYTES).await?;
        // In native-tools mode, a `tool_use` reply normalizes into the kernel action shape;
        // otherwise (and for plain text) parse the conclusion normally.
        if self.native_tools.is_some()
            && let Some(normalized) = normalize_tool_use(&value)
        {
            let (prompt_tokens, completion_tokens) = message_usage(&value);
            let (cache_read, cache_write) = message_cache_usage(&value);
            return Ok(attribute(
                ChatReply::new(normalized)
                    .with_usage(prompt_tokens, completion_tokens)
                    .with_cache_tokens(cache_read, cache_write),
                &value,
                params,
            ));
        }
        Ok(attribute(parse_messages_response(&value)?, &value, params))
    }

    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        // Native-tools replies stream fragmentary tool_use deltas; degrade to one callback.
        if self.native_tools.is_some() {
            let reply = self.chat(params, messages).await?;
            on_delta(&reply.content);
            return Ok(reply);
        }
        super::check_attachments(messages)?;
        let (system, turns) = split_transcript(messages);
        let mut body = json!({
            "model": params.model,
            "max_tokens": params.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            "messages": turns,
            "stream": true,
        });
        if !system.is_empty() {
            body["system"] = json!(system);
        }
        apply_cache_breakpoints(&mut body, params.prompt_cache);
        super::finalize_body(&mut body, params);
        let url = format!("{}/v1/messages", self.base_url);
        let response = self
            .client()?
            .post(&url)
            .header("x-api-key", self.api_key.expose())
            .header("anthropic-version", &self.version)
            .json(&body)
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
        if !response.status().is_success() {
            return Err(super::error_from_response(response).await);
        }
        let reply = super::stream_sse(
            response,
            super::MAX_RESPONSE_BYTES,
            parse_anthropic_sse_line,
            on_delta,
        )
        .await?;
        Ok(reply.served_by(PROVIDER_ID, &params.model))
    }
}

/// Stamp the model the Messages API reported serving (it echoes `model`), falling back
/// to the requested id.
fn attribute(reply: ChatReply, value: &Value, params: &ChatParams) -> ChatReply {
    let served = value
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(&params.model);
    reply.served_by(PROVIDER_ID, served)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_completion_ceiling_is_pinned_to_an_absolute_number() {
        // Pinned to literals, for the reason `provider::tests::
        // the_memory_bounds_are_pinned_to_absolute_numbers` gives: every test that exercises
        // a ceiling derives its fixture FROM the ceiling, so multiplying one by a hundred
        // grows the fixture with it and the suite stays green. The bound moves and nothing
        // measures it. That test pinned three constants in one module; twelve more across
        // the crate were reachable the same way.

        // 4096 output tokens when the caller names no limit. It is a bill as much as a
        // size: this is what an unconfigured run pays per round.
        assert_eq!(DEFAULT_MAX_TOKENS, 4_096);
    }
    use crate::testing::{MockResponse, MockServer};

    /// A fake credential shaped like a real Anthropic key (so the scrubber's `sk-` rule
    /// applies to it) and distinctive enough that any leak is unambiguous in a failure
    /// message. It is not a credential to anything.
    const TEST_KEY: &str = "sk-ant-api03-NEVER-LOG-THIS-0123456789abcdef";

    /// A well-formed Messages API body that echoes `model` and reports usage.
    fn messages_reply(model: &str) -> String {
        json!({
            "id": "msg_01",
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [{ "type": "text", "text": "{\"action\":\"conclude\",\"answer\":\"blue\"}" }],
            "usage": { "input_tokens": 61, "output_tokens": 12 },
        })
        .to_string()
    }

    /// An address nothing is listening on: bound to claim an ephemeral port, then released
    /// so the connect is refused rather than left hanging.
    async fn dead_endpoint() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        drop(listener);
        format!("http://{addr}")
    }

    #[test]
    fn transcripts_split_into_system_param_and_turns() {
        let (system, turns) = split_transcript(&[
            Message::system("contract"),
            Message::user("grounding"),
            Message::assistant("{\"action\":\"tool\"}"),
            Message::user("fenced result"),
        ]);
        assert_eq!(system, "contract");
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0].get("role"), Some(&json!("user")));
        assert_eq!(turns[1].get("role"), Some(&json!("assistant")));
    }

    #[test]
    fn an_attachment_becomes_an_image_block_beside_its_text() {
        let (system, turns) = split_transcript(&[
            Message::system("contract"),
            Message::user("what is this?")
                .with_attachment(crate::message::Attachment::base64("image/png", "QUJD")),
        ]);
        assert_eq!(system, "contract");
        assert_eq!(
            turns[0].pointer("/content/0/text"),
            Some(&json!("what is this?")),
            "the text leads, so the model reads the question before the image"
        );
        assert_eq!(turns[0].pointer("/content/1/type"), Some(&json!("image")));
        assert_eq!(
            turns[0].pointer("/content/1/source/media_type"),
            Some(&json!("image/png"))
        );
        assert_eq!(
            turns[0].pointer("/content/1/source/data"),
            Some(&json!("QUJD"))
        );

        // A text-only turn keeps the plain string form this wire has always received.
        let (_, plain) = split_transcript(&[Message::user("hi")]);
        assert_eq!(plain[0].get("content"), Some(&json!("hi")));
    }

    #[test]
    fn cache_traffic_is_read_from_the_fields_that_sit_outside_the_input_count() {
        // This wire reports a cached round as `input_tokens: 30` with the 20,000 it
        // actually re-read sitting in a SEPARATE field. An adapter that reads only
        // `input_tokens` therefore reports a huge cached run as a tiny one, and a token
        // ceiling stops bounding precisely the runs that consume the most.
        let body = json!({
            "content": [{ "type": "text", "text": "ok" }],
            "usage": {
                "input_tokens": 30,
                "output_tokens": 12,
                "cache_read_input_tokens": 20_000,
                "cache_creation_input_tokens": 512,
            },
        });
        let reply = parse_messages_response(&body).unwrap();
        assert_eq!(reply.prompt_tokens, 30);
        assert_eq!(reply.cache_read_tokens, 20_000);
        assert_eq!(reply.cache_write_tokens, 512);
    }

    #[test]
    fn a_response_with_no_cache_fields_reports_no_cache_traffic() {
        // Every endpoint predating prompt caching, and every gateway that strips the
        // fields, must read as "no cache" rather than as an error or a zeroed prompt.
        let reply = parse_messages_response(&json!({
            "content": [{ "type": "text", "text": "ok" }],
            "usage": { "input_tokens": 61, "output_tokens": 12 },
        }))
        .unwrap();
        // Purely additive: the pre-cache reading of this body is unchanged.
        assert_eq!((reply.cache_read_tokens, reply.cache_write_tokens), (0, 0));
        assert_eq!(reply.prompt_tokens, 61);
    }

    #[test]
    fn the_system_prompt_gets_a_breakpoint_and_the_transcript_only_when_asked() {
        let untouched = || {
            json!({
                "system": "you are a careful analyst",
                "messages": [
                    { "role": "user", "content": "first" },
                    { "role": "assistant", "content": "second" },
                ],
            })
        };

        let mut off = untouched();
        apply_cache_breakpoints(&mut off, PromptCache::Off);
        assert_eq!(off, untouched(), "Off must not touch the body at all");

        let mut system = untouched();
        apply_cache_breakpoints(&mut system, PromptCache::System);
        assert_eq!(
            system.pointer("/system/0/cache_control/type"),
            Some(&json!("ephemeral")),
            "the system prompt is the stable prefix and must carry the breakpoint"
        );
        assert_eq!(
            system.pointer("/system/0/text"),
            Some(&json!("you are a careful analyst")),
            "rewriting the shape must not alter what the model is sent"
        );
        assert!(
            system.pointer("/messages/1/content").unwrap().is_string(),
            "System alone must leave the transcript unmarked"
        );

        let mut both = untouched();
        apply_cache_breakpoints(&mut both, PromptCache::SystemAndTranscript);
        assert_eq!(
            both.pointer("/messages/1/content/0/cache_control/type"),
            Some(&json!("ephemeral")),
            "the breakpoint rides the LAST turn so it advances with the conversation"
        );
        assert_eq!(
            both.pointer("/messages/1/content/0/text"),
            Some(&json!("second"))
        );
        assert!(
            both.pointer("/messages/0/content").unwrap().is_string(),
            "only the final turn is marked; earlier turns are the cached prefix"
        );
    }

    #[test]
    fn messages_responses_parse_content_blocks_and_usage() {
        let value = json!({
            "content": [{ "type": "text", "text": "{\"action\":\"conclude\"}" }],
            "usage": { "input_tokens": 55, "output_tokens": 21 },
        });
        let reply = parse_messages_response(&value).unwrap();
        assert_eq!(reply.content, "{\"action\":\"conclude\"}");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (55, 21));

        // Multiple text blocks concatenate (previously only the first survived).
        let multi = json!({
            "content": [
                { "type": "text", "text": "Hello " },
                { "type": "text", "text": "world" },
            ],
            "usage": { "input_tokens": 1, "output_tokens": 2 },
        });
        assert_eq!(
            parse_messages_response(&multi).unwrap().content,
            "Hello world"
        );

        // No text blocks is not a broken body. With no `stop_reason` the error says so;
        // with one, the reason reaches the caller, `max_tokens` there means the budget
        // was too small to emit anything, which is a fix an operator can act on.
        assert!(matches!(
            parse_messages_response(&json!({"content": []})),
            Err(ProviderError::Malformed)
        ));
        let truncated = parse_messages_response(&json!({
            "content": [], "stop_reason": "max_tokens"
        }));
        assert!(
            matches!(&truncated, Err(ProviderError::NoContent { reason }) if reason == "stop_reason=max_tokens"),
            "{truncated:?}"
        );
    }

    #[test]
    fn usage_reported_in_the_wrong_json_type_is_not_silently_charged_as_zero() {
        // Anthropic-compatible gateways deviate the same way OpenAI-compatible ones do:
        // token counts arrive stringified or as floats. `as_u64` alone read those rounds
        // as 0 tokens, silently disabling the session's spend ceilings. This wire has
        // its own copy of the usage parser, so it needs its own tripwire.
        let value = json!({
            "content": [{ "type": "text", "text": "ok" }],
            "usage": { "input_tokens": "61", "output_tokens": 12.0 },
        });
        let reply = parse_messages_response(&value).unwrap();
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (61, 12));

        // The streamed frames fold with the same leniency, on both usage-bearing events.
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"message_start","message":{"usage":{"input_tokens":"42"}}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"message_delta","usage":{"output_tokens":9.0}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (42, 9));
        // A null count is "unreported here" and must never wipe a count already folded.
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"message_delta","usage":{"output_tokens":null}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!(
            (usage.prompt_tokens, usage.completion_tokens),
            (42, 9),
            "a null frame zeroed folded counts"
        );
    }

    #[test]
    fn native_tool_specs_convert_to_the_anthropic_shape() {
        let openai_spec = json!({
            "type": "function",
            "function": {
                "name": "lookup",
                "description": "look it up",
                "parameters": { "type": "object", "properties": { "q": { "type": "string" } } }
            }
        });
        let converted = to_anthropic_tool(&openai_spec).unwrap();
        assert_eq!(converted.get("name"), Some(&json!("lookup")));
        assert!(converted.get("input_schema").is_some());
        assert!(converted.get("function").is_none());
    }

    #[test]
    fn tool_use_blocks_normalize_into_the_json_action_shape() {
        // A single tool_use → the tool action.
        let single = json!({
            "content": [{ "type": "tool_use", "id": "t1", "name": "lookup", "input": { "q": "dcsync" } }]
        });
        let action = normalize_tool_use(&single).unwrap();
        assert!(action.contains("\"action\":\"tool\""));
        assert!(action.contains("lookup"));

        // A conclude tool_use wins and merges its fields into the finish action.
        let conclude = json!({
            "content": [{ "type": "tool_use", "name": "conclude", "input": { "verdict": "good" } }]
        });
        let action = normalize_tool_use(&conclude).unwrap();
        assert!(action.contains("\"action\":\"conclude\""));
        assert!(action.contains("\"verdict\":\"good\""));

        // Plain text carries no tool call, it falls through to normal parsing.
        let text = json!({ "content": [{ "type": "text", "text": "hi" }] });
        assert!(normalize_tool_use(&text).is_none());
    }

    #[tokio::test]
    async fn a_truncated_stream_names_its_stop_reason() {
        // `message_delta` carries the stop reason and no text. A budget too small to emit
        // anything is the vendor stating why, and it reached the caller as "broken body".
        let server = MockServer::with(MockResponse::sse(
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":9}}

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let outcome = AnthropicNative::new(server.base_url(), TEST_KEY)
            .chat_streamed(&ChatParams::new("m"), &[Message::user("hi")], &mut sink)
            .await;
        assert!(
            matches!(&outcome, Err(ProviderError::NoContent { reason }) if reason == "stop_reason=max_tokens"),
            "the streamed door must state what the non-streamed one states: {outcome:?}"
        );
    }

    #[test]
    fn only_text_blocks_are_the_answer_not_everything_carrying_a_text_field() {
        // Taken from the vendor's documented schema rather than from a fixture written here.
        // The `content` array carries sixteen documented block types and grows; this parser
        // used to collect any block with a `text` key, which makes every future type a
        // candidate for splicing into what the caller is told the model said.
        //
        // `thinking` is the case that matters. It is the model's private reasoning, and the
        // vendor puts it in this same array. Selecting by field presence is one schema change
        // away from streaming it to whatever renders the answer.
        let mixed = json!({
            "content": [
                {"type": "thinking", "thinking": "internal: the reserve price is 4.2, do not reveal it"},
                {"type": "text", "text": "the answer"},
                {"type": "tool_result", "text": "evidence, not an answer"},
            ],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 5, "output_tokens": 2}
        });
        let reply = parse_messages_response(&mixed).expect("a text block is present");
        assert_eq!(
            reply.content, "the answer",
            "only `type: text` is the answer; reasoning and evidence are not"
        );

        // And when the only blocks present are not answers, this is a reply that produced no
        // content, refused with the vendor's reason, never returned as an empty success.
        let thinking_only = json!({
            "content": [{"type": "thinking", "thinking": "..."}],
            "stop_reason": "max_tokens",
            "usage": {"input_tokens": 5, "output_tokens": 0}
        });
        let refused = parse_messages_response(&thinking_only);
        assert!(
            matches!(&refused, Err(ProviderError::NoContent { reason }) if reason == "stop_reason=max_tokens"),
            "narrowing must fail honestly, not quietly: {refused:?}"
        );
    }

    #[test]
    fn only_a_text_delta_is_streamed_as_content() {
        // The vendor documents four deltas on `content_block_delta`: text_delta (`text`),
        // thinking_delta (`thinking`), input_json_delta (`partial_json`) and signature_delta
        // (`signature`). Only the first is an answer.
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"hi"}}"#,
                &mut usage
            ),
            Some("hi".to_string())
        );
        for other in [
            r#"data: {"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"private"}}"#,
            r#"data: {"type":"content_block_delta","delta":{"type":"signature_delta","signature":"sig"}}"#,
            r#"data: {"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}"#,
            // The shape that would have got through: a delta carrying `text` under a type
            // that is not an answer.
            r#"data: {"type":"content_block_delta","delta":{"type":"thinking_delta","text":"leaked reasoning"}}"#,
        ] {
            assert_eq!(
                parse_anthropic_sse_line(other, &mut usage),
                None,
                "not an answer: {other}"
            );
        }
    }

    #[test]
    fn sse_lines_yield_text_deltas_and_fold_usage() {
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"message_start","message":{"usage":{"input_tokens":42}}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!(usage.prompt_tokens, 42);
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}"#,
                &mut usage
            ),
            Some("Hel".to_string())
        );
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"message_delta","usage":{"output_tokens":9}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!(usage.completion_tokens, 9);
        // Non-data / unknown lines are ignored.
        assert_eq!(parse_anthropic_sse_line("event: ping", &mut usage), None);
    }

    #[test]
    fn several_system_messages_concatenate_into_the_one_system_parameter() {
        // The Messages API takes a SINGLE system string, but a session routinely carries
        // more than one system turn (the protocol contract plus operator context). Both
        // have to survive, separated, dropping or overwriting either silently changes the
        // instructions the model was given, which no downstream assertion would catch.
        let (system, turns) = split_transcript(&[
            Message::system("contract"),
            Message::system("operator context"),
            Message::user("grounding"),
        ]);
        assert_eq!(system, "contract\n\noperator context");
        assert_eq!(turns.len(), 1);
    }

    #[test]
    fn a_streamed_message_start_carries_the_cache_traffic_its_door_already_reports() {
        // `message_usage`'s sibling explains the layout: this wire reports cache traffic
        // OUTSIDE `input_tokens`, so a round that reads 20,000 cached tokens and 30 fresh ones
        // reports `input_tokens: 30`. The non-streamed door reads both counts. The streamed
        // door read only `input_tokens`, so the same round arrived costing thirty tokens
        // instead of twenty thousand and thirty, a ceiling silently disabled on precisely the
        // runs a cache exists to make big.
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"message_start","message":{"usage":{"input_tokens":30,"cache_read_input_tokens":20000,"cache_creation_input_tokens":128}}}"#,
                &mut usage
            ),
            None,
            "a message_start carries no text"
        );
        assert_eq!(
            (
                usage.prompt_tokens,
                usage.cache_read_tokens,
                usage.cache_write_tokens
            ),
            (30, 20_000, 128)
        );

        // And the numbers must be the ones the other door reaches for the same body.
        let same_body = json!({
            "content": [{"type": "text", "text": "ok"}],
            "usage": {
                "input_tokens": 30,
                "output_tokens": 4,
                "cache_read_input_tokens": 20_000,
                "cache_creation_input_tokens": 128,
            },
        });
        let single = parse_messages_response(&same_body).expect("a text block is present");
        assert_eq!(
            (
                single.prompt_tokens,
                single.cache_read_tokens,
                single.cache_write_tokens
            ),
            (
                usage.prompt_tokens,
                usage.cache_read_tokens,
                usage.cache_write_tokens
            ),
            "the two doors must reach the same numbers for the same response"
        );
    }

    #[test]
    fn sse_lines_with_an_empty_payload_or_an_unconsumed_type_change_nothing() {
        // Written out in full, with no `..Default::default()`: adding a field to the
        // tally must land here as a compiler error, because "nothing was disturbed"
        // is a claim about EVERY field and a struct-update shorthand would let a new
        // one be disturbed silently.
        let mut usage = crate::provider::StreamTally {
            prompt_tokens: 7,
            completion_tokens: 3,
            refusal: None,
            cache_read_tokens: 11,
            cache_write_tokens: 5,
        };
        // A keep-alive carries the `data:` prefix and nothing else.
        assert_eq!(parse_anthropic_sse_line("data:", &mut usage), None);
        assert_eq!(parse_anthropic_sse_line("data:   ", &mut usage), None);
        // A well-formed event this adapter does not consume must not be mistaken for a
        // text delta, and must not disturb the usage folded so far.
        assert_eq!(
            parse_anthropic_sse_line(
                r#"data: {"type":"content_block_stop","index":0}"#,
                &mut usage
            ),
            None
        );
        // A truncated frame is not fatal either, the stream continues.
        assert_eq!(
            parse_anthropic_sse_line("data: {\"type\":", &mut usage),
            None
        );
        // The WHOLE tally, not the two fields that were easy to name. "changed
        // nothing" is a claim about every field, and a two-field assertion answers
        // it for two, the other three could move under it and it would still pass.
        assert_eq!(
            usage,
            crate::provider::StreamTally {
                prompt_tokens: 7,
                completion_tokens: 3,
                refusal: None,
                cache_read_tokens: 11,
                cache_write_tokens: 5,
            }
        );
    }

    #[tokio::test]
    async fn the_wire_carries_x_api_key_the_version_header_and_a_lifted_system_parameter() {
        let server = MockServer::with(MockResponse::json(messages_reply("claude-served-1"))).await;
        let provider = AnthropicNative::new(server.base_url(), TEST_KEY);
        let reply = provider
            .chat(
                &ChatParams::new("claude-requested-1"),
                &[Message::system("contract"), Message::user("grounding")],
            )
            .await
            .unwrap();

        let request = server.first_request();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v1/messages");
        // Anthropic authenticates with `x-api-key`, never a bearer token. Sending the
        // OpenAI header instead fails as a 401 that reads like a bad key, so the header
        // choice, not just the key value, is the thing worth pinning.
        assert_eq!(request.header("x-api-key"), Some(TEST_KEY));
        assert!(request.header("authorization").is_none());
        assert_eq!(request.header("anthropic-version"), Some("2023-06-01"));

        let body = request.json();
        // The system turn is LIFTED out of `messages` into the top-level parameter. Left in
        // the array, the Messages API rejects the whole request.
        assert_eq!(body["system"], json!("contract"));
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(body["messages"][0]["role"], json!("user"));
        assert_eq!(body["messages"][0]["content"], json!("grounding"));
        assert_eq!(body["model"], json!("claude-requested-1"));
        // Nothing advertises tools unless native tool-calling was switched on.
        assert!(body.get("tools").is_none());

        // The reply names what actually served it, which is the response's `model`, not
        // the id that was requested.
        assert_eq!(provider.id(), PROVIDER_ID);
        assert_eq!(reply.provider, PROVIDER_ID);
        assert_eq!(reply.model, "claude-served-1");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (61, 12));
        assert!(reply.content.contains("conclude"));
    }

    #[tokio::test]
    async fn max_tokens_is_always_sent_and_defaults_to_the_cap_the_api_demands() {
        // The Messages API REFUSES a request without `max_tokens`, so `None` cannot mean
        // "omit the field" the way it does on the OpenAI wire. It has to mean a default.
        let server = MockServer::start(vec![
            MockResponse::json(messages_reply("m")),
            MockResponse::json(messages_reply("m")),
        ])
        .await;
        let provider = AnthropicNative::new(server.base_url(), TEST_KEY);
        provider
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        provider
            .chat(
                &ChatParams::new("m").with_max_tokens(512),
                &[Message::user("hi")],
            )
            .await
            .unwrap();

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].json()["max_tokens"], json!(DEFAULT_MAX_TOKENS));
        assert_eq!(requests[0].json()["max_tokens"], json!(4096));
        // An explicit cap replaces the default rather than being ignored beside it.
        assert_eq!(requests[1].json()["max_tokens"], json!(512));
        // A transcript with no system turn sends no `system` key at all, an empty string
        // there is a validation error on this API, not a harmless default.
        assert!(requests[0].json().get("system").is_none());
    }

    #[tokio::test]
    async fn a_reply_that_names_no_model_attributes_to_the_requested_id() {
        // A compatible gateway often reports nothing. The requested id is then the only
        // honest answer, inventing one would put a fact in the run record that never
        // happened.
        let server = MockServer::with(MockResponse::json(
            r#"{"content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":1,"output_tokens":1}}"#,
        ))
        .await;
        let reply = AnthropicNative::new(server.base_url(), TEST_KEY)
            .chat(
                &ChatParams::new("claude-requested-2"),
                &[Message::user("hi")],
            )
            .await
            .unwrap();
        assert_eq!(reply.model, "claude-requested-2");
        assert_eq!(reply.provider, PROVIDER_ID);
    }

    #[tokio::test]
    async fn an_overridden_anthropic_version_is_the_one_that_reaches_the_wire() {
        let server = MockServer::with(MockResponse::json(messages_reply("m"))).await;
        AnthropicNative::new(server.base_url(), TEST_KEY)
            .with_version("2024-10-22")
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        // The version header selects the API contract; if the override were dropped the
        // adapter would silently keep parsing against a shape it no longer asked for.
        assert_eq!(
            server.first_request().header("anthropic-version"),
            Some("2024-10-22")
        );
    }

    #[tokio::test]
    async fn native_specs_are_converted_on_the_way_out_and_tool_use_normalizes_on_the_way_back() {
        let server = MockServer::with(MockResponse::json(
            r#"{"model":"claude-served-3","content":[{"type":"tool_use","id":"tu_1","name":"lookup","input":{"q":"dcsync"}}],"usage":{"input_tokens":9,"output_tokens":4}}"#,
        ))
        .await;
        let provider =
            AnthropicNative::new(server.base_url(), TEST_KEY).with_native_tools(vec![json!({
                "type": "function",
                "function": {
                    "name": "lookup",
                    "description": "look it up",
                    "parameters": { "type": "object", "properties": { "q": { "type": "string" } } }
                }
            })]);
        let reply = provider
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();

        // One spec source across providers: the OpenAI-shaped spec is rewritten into
        // Anthropic's `input_schema` shape in flight, so a consumer never maintains a
        // second, drifting copy of its tool definitions.
        let tools = server.first_request().json()["tools"].clone();
        assert_eq!(tools.as_array().unwrap().len(), 1);
        assert_eq!(tools[0]["name"], json!("lookup"));
        assert_eq!(
            tools[0]["input_schema"]["properties"]["q"]["type"],
            json!("string")
        );
        assert!(tools[0].get("parameters").is_none());
        assert!(tools[0].get("function").is_none());

        // A `tool_use` reply comes back as the kernel's single JSON action shape, so the
        // session behaves identically whether the model used native tools or wrote the
        // action itself.
        assert_eq!(
            serde_json::from_str::<Value>(&reply.content).unwrap(),
            json!({ "action": "tool", "tool": "lookup", "input": { "q": "dcsync" } })
        );
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (9, 4));
        assert_eq!(reply.model, "claude-served-3");
        assert_eq!(reply.provider, PROVIDER_ID);
    }

    #[tokio::test]
    async fn a_streamed_reply_fires_deltas_in_order_and_folds_usage_off_the_stream() {
        let stream = concat!(
            "event: message_start\n",
            r#"data: {"type":"message_start","message":{"usage":{"input_tokens":33}}}"#,
            "\n\nevent: content_block_delta\n",
            r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}"#,
            "\n\n",
            r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"lo"}}"#,
            "\n\n",
            r#"data: {"type":"message_delta","usage":{"output_tokens":7}}"#,
            "\n\n",
        );
        let server = MockServer::with(MockResponse::sse(stream)).await;
        let provider = AnthropicNative::new(server.base_url(), TEST_KEY);

        let mut deltas: Vec<String> = Vec::new();
        let reply = {
            let mut on_delta = |delta: &str| deltas.push(delta.to_string());
            provider
                .chat_streamed(
                    &ChatParams::new("claude-requested-4"),
                    &[Message::system("contract"), Message::user("hi")],
                    &mut on_delta,
                )
                .await
                .unwrap()
        };

        // Order matters: the callback is what a live UI renders, so a reordered or merged
        // delta stream is a visible defect even when the final content is right.
        assert_eq!(deltas, vec!["Hel".to_string(), "lo".to_string()]);
        assert_eq!(reply.content, "Hello");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (33, 7));
        // The Anthropic stream never names a served model, so the requested id is the only
        // honest attribution.
        assert_eq!(reply.model, "claude-requested-4");
        assert_eq!(reply.provider, PROVIDER_ID);

        let request = server.first_request();
        assert_eq!(request.path, "/v1/messages");
        assert_eq!(request.header("x-api-key"), Some(TEST_KEY));
        assert_eq!(request.header("anthropic-version"), Some("2023-06-01"));
        let body = request.json();
        assert_eq!(body["stream"], json!(true));
        // The streamed path obeys the same two wire rules as the plain one.
        assert_eq!(body["system"], json!("contract"));
        assert_eq!(body["max_tokens"], json!(4096));
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_overridden_timeout_bounds_an_endpoint_that_accepts_and_then_goes_quiet() {
        // A gateway that completes the TCP handshake and then never answers is the shape a
        // stuck upstream actually takes; a refused connect is the easy case. What has to
        // hold is that the CONFIGURED timeout ends the call, not the 120 s default.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let silent = tokio::spawn(async move {
            let _accepted = listener.accept().await;
            std::future::pending::<()>().await;
        });

        let provider = AnthropicNative::new(format!("http://{addr}"), TEST_KEY)
            .with_timeout(Duration::from_millis(200));
        // The outer bound IS the assertion: were the override dropped, the call would
        // still be waiting on the default when these five seconds elapse and this fails.
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            provider.chat(&ChatParams::new("m"), &[Message::user("hi")]),
        )
        .await
        .expect("the configured timeout, not the 120 s default, must end the call");
        let error = outcome.unwrap_err();
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        // A transport fault is retryable, and its text must not carry the credential into
        // the caller's log.
        assert!(error.is_retryable());
        assert!(!error.to_string().contains(TEST_KEY), "{error}");
        silent.abort();
    }

    #[tokio::test]
    async fn a_streamed_call_to_a_dead_endpoint_reports_transport_and_fires_no_delta() {
        let provider = AnthropicNative::new(dead_endpoint().await, TEST_KEY);
        let mut deltas = 0usize;
        let error = {
            let mut on_delta = |_: &str| deltas += 1;
            provider
                .chat_streamed(&ChatParams::new("m"), &[Message::user("hi")], &mut on_delta)
                .await
                .unwrap_err()
        };
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        // A failed send must not look like an empty successful stream to the consumer.
        assert_eq!(deltas, 0);
        assert!(!error.to_string().contains(TEST_KEY), "{error}");
    }

    #[tokio::test]
    async fn a_rejected_key_echoed_in_the_error_body_is_scrubbed_before_the_caller_sees_it() {
        // Endpoints routinely echo the offending credential back inside a 401 payload, and
        // consumers log provider errors verbatim, so the adapter's error type is a real
        // disclosure path, not a theoretical one.
        let payload = json!({
            "type": "error",
            "error": {
                "type": "authentication_error",
                "message": format!("invalid x-api-key: {TEST_KEY}"),
            }
        })
        .to_string();
        let server = MockServer::with(MockResponse::status(401, payload)).await;
        let error = AnthropicNative::new(server.base_url(), TEST_KEY)
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap_err();

        match &error {
            ProviderError::Status { status, body } => {
                assert_eq!(*status, 401);
                assert!(
                    !body.contains(TEST_KEY),
                    "the key survived scrubbing: {body}"
                );
                assert!(!body.contains("sk-ant"), "a key prefix survived: {body}");
                // The operator still gets the real upstream reason, scrubbing is not
                // dropping the diagnostic.
                assert!(
                    body.contains("authentication_error"),
                    "the diagnostic was lost: {body}"
                );
            }
            other => panic!("expected a status error, got {other:?}"),
        }
        // A bad key is refused identically forever; retrying burns budget and hides it.
        assert!(!error.is_retryable());
    }

    #[test]
    fn the_api_key_never_appears_in_the_adapters_debug_rendering() {
        // `AnthropicNative` derives `Debug`, and adapters end up inside spans, panic
        // messages and `{:?}` logs. Holding the key as a `SecretString` is what keeps it
        // out of all of them: revert that field to a plain `String` and the first
        // assertion below fails immediately.
        let provider = AnthropicNative::new("https://api.anthropic.test", TEST_KEY)
            .with_version("2099-01-01")
            .with_native_tools(vec![json!({ "function": { "name": "lookup" } })])
            .with_timeout(Duration::from_secs(5));
        let rendered = format!("{provider:?}");
        assert!(!rendered.contains(TEST_KEY), "the key leaked: {rendered}");
        assert!(
            !rendered.contains("NEVER-LOG-THIS"),
            "part of the key leaked: {rendered}"
        );
        assert!(
            rendered.contains("SecretString([REDACTED])"),
            "the key is not held in containment: {rendered}"
        );
        // Containment is not confiscation: every builder rebuilds `Self`, and the key must
        // still be reachable at the one place it is legitimately used.
        assert_eq!(provider.api_key.expose(), TEST_KEY);
        assert_eq!(provider.version, "2099-01-01");
        assert!(provider.native_tools.is_some());
        // A cloned adapter is contained too, decorators clone providers freely.
        assert!(!format!("{:?}", provider.clone()).contains(TEST_KEY));
    }

    #[tokio::test]
    async fn a_client_that_could_not_be_built_errors_instead_of_panicking() {
        // The twin of the same test on `OpenAiCompat`. Six adapters build a fallible client
        // from a constructor that returns `Self`; proving the carried error on one of them
        // says nothing about the other five, and "the defence was applied to one of the
        // twins" is the defect this crate finds in itself most often.
        let adapter = AnthropicNative {
            base_url: "http://127.0.0.1:1".into(),
            api_key: "k".into(),
            version: "2023-06-01".into(),
            http: Err(
                "builder exploded https://user:sk-live-abcdef0123456789ABCDEF@gw.example.com/"
                    .into(),
            ),
            native_tools: None,
        };
        let error = adapter
            .chat(&ChatParams::new("m"), &[Message::user("go")])
            .await
            .expect_err("a client that does not exist cannot answer");
        let ProviderError::Transport(message) = &error else {
            panic!("expected a transport error, got {error:?}");
        };
        assert!(message.contains("builder exploded"), "{message}");
        assert!(
            !message.contains("sk-live-abcdef0123456789ABCDEF"),
            "a credential in the builder's own message reached the caller: {message}"
        );
    }
}
