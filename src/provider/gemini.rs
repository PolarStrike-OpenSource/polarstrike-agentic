//! The Google Gemini native adapter (`POST {base}/v1beta/models/{model}:generateContent`).
//!
//! The second non-OpenAI wire shape. The differences it absorbs: auth via the
//! `x-goog-api-key` header, system prompts as a top-level `systemInstruction` part, the
//! `user`/`model` role vocabulary (no `assistant`), sampling under `generationConfig`,
//! `parts`-array content, and `usageMetadata` token naming. Pair with
//! [`RetryProvider`](super::retry::RetryProvider) for backoff, this adapter keeps the
//! transport minimal.

use super::BuildHttpClient;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{ChatParams, ChatReply, Provider, ProviderError};
use crate::message::{AttachmentSource, Message, Role};
use crate::secret::SecretString;

/// This adapter's [`Provider::id`].
pub const PROVIDER_ID: &str = "gemini";

/// A Google Gemini (Generative Language API) endpoint.
///
/// # Examples
///
/// ```
/// use polarstrike_agentic::provider::gemini::GeminiNative;
///
/// let provider = GeminiNative::new(std::env::var("GEMINI_API_KEY").unwrap_or_default());
/// ```
#[derive(Debug, Clone)]
pub struct GeminiNative {
    base_url: String,
    api_key: SecretString,
    http: Result<reqwest::Client, String>,
    native_tools: Option<Vec<Value>>,
}

impl GeminiNative {
    /// An adapter for the hosted API. The key is required. There is no keyless mode on
    /// this wire.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self::with_base_url("https://generativelanguage.googleapis.com", api_key)
    }

    /// An adapter for a compatible gateway at `base_url`.
    pub fn with_base_url(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build_http_client();
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: SecretString::new(api_key.into()),
            http,
            native_tools: None,
        }
    }

    /// Switch to native tool-calling. Pass the **same** specs used for the OpenAI wire
    /// ([`ToolRegistry::native_specs`](crate::tool::ToolRegistry::native_specs) +
    /// [`conclude_function_spec`](super::openai::conclude_function_spec)); the adapter emits
    /// them as Gemini `functionDeclarations` and normalizes `functionCall` replies back into
    /// the kernel's one JSON action shape, session and protocol unchanged.
    #[must_use]
    pub fn with_native_tools(mut self, specs: Vec<Value>) -> Self {
        self.native_tools = Some(specs.iter().filter_map(to_gemini_decl).collect());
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

/// Build the `generateContent` request body from a kernel transcript: system messages
/// concatenate into `systemInstruction`, user turns keep `user`, assistant turns become
/// the `model` role, and every content is a single text part.
pub(crate) fn build_generate_body(params: &ChatParams, messages: &[Message]) -> Value {
    let mut system = String::new();
    let mut contents = Vec::new();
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
                    "model"
                };
                contents.push(json!({ "role": role, "parts": message_parts(message) }));
            }
        }
    }
    // This wire nests its sampling parameters, so temperature is placed here rather than by
    // `finalize_body`, and omitted entirely when the caller chose none.
    let mut generation = json!({});
    if let Some(temperature) = params.temperature {
        generation["temperature"] = json!(temperature);
    }
    if let Some(max) = params.max_tokens {
        generation["maxOutputTokens"] = json!(max);
    }
    let mut body = json!({ "contents": contents, "generationConfig": generation });
    if !system.is_empty() {
        body["systemInstruction"] = json!({ "parts": [{ "text": system }] });
    }
    // Merge only: the recursive merge means `{"generationConfig": {"thinkingConfig": …}}`
    // extends the block built above instead of replacing it.
    if let Some(extra) = &params.provider_params {
        super::merge_params(&mut body, extra);
    }
    body
}

/// The shared attachment refusals, plus the one specific to this wire.
///
/// This wire carries inline bytes as `inlineData` and has no fetch-this-URL part, so a
/// URL-sourced attachment cannot be expressed here at all. Refusing is the only honest
/// option: dropping it would leave the model answering confidently about an image it was
/// never shown, which is worse than an error the caller can see.
fn check_inputs(messages: &[Message]) -> Result<(), ProviderError> {
    super::check_attachments(messages)?;
    for message in messages {
        if message
            .attachments
            .iter()
            .any(|a| matches!(a.source, AttachmentSource::Url(_)))
        {
            return Err(ProviderError::UnsupportedInput {
                reason: "this wire has no URL image part; send the bytes with \
                     `Attachment::base64` instead"
                    .to_string(),
            });
        }
    }
    Ok(())
}

/// The `parts` array for one message: its text, then one part per attachment.
///
/// Only inline attachments appear here; a URL-sourced one never reaches this function
/// because [`check_inputs`] refuses the request first.
fn message_parts(message: &Message) -> Vec<Value> {
    let mut parts = Vec::with_capacity(message.attachments.len() + 1);
    if !message.content.is_empty() || message.attachments.is_empty() {
        parts.push(json!({ "text": message.content }));
    }
    for attachment in &message.attachments {
        if let AttachmentSource::Base64(data) = &attachment.source {
            parts.push(json!({
                "inlineData": { "mimeType": attachment.media_type, "data": data },
            }));
        }
    }
    parts
}

/// Convert an OpenAI-style function spec into a Gemini `functionDeclaration`.
fn to_gemini_decl(spec: &Value) -> Option<Value> {
    let function = spec.get("function").unwrap_or(spec);
    let name = function.get("name").and_then(Value::as_str)?;
    let description = function
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let parameters = sanitize_gemini_schema(
        &function
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object" })),
    );
    Some(json!({ "name": name, "description": description, "parameters": parameters }))
}

/// Rewrite a JSON-Schema document into the OpenAPI-3.0 subset this wire accepts.
///
/// Two different operations, and the second one used to be a surrender.
///
/// **Dropped:** `additionalProperties` (present in the default and `conclude` tool schemas)
/// and `title`, the vendor lists `title`, but a nested one has been read as a callable
/// function, so it is not worth the risk here, plus every remaining `$`-prefixed key, which
/// is where the JSON-Schema meta vocabulary (`$schema`, `$id`, `$comment`, `$anchor`) lives.
/// Dropped by *shape* rather than by a list of three names: the subset below has no
/// `$`-prefixed field at all, so a name nobody here has heard of is one this wire rejects.
///
/// **Translated:** `$defs` and `$ref`. This wire does support schema references, it spells
/// them **`defs` and `ref`, without the `$`**, because its vocabulary is OpenAPI's rather
/// than JSON Schema's. `schemars` emits the `$` forms, so every derived schema with a nested
/// type was rejected with an opaque `400 INVALID_ARGUMENT`, and the note that used to sit
/// here called those schemas unsupported and sent the reader to the JSON protocol. They were
/// never unsupported. They were spelled with one extra character.
///
/// A `$ref`'s *value* is rewritten with it (`#/$defs/Name` -> `#/defs/Name`), since a pointer
/// into a key that has been renamed resolves to nothing. The vendor requires a reference to
/// name a direct child of `defs`, which is the only shape `schemars` produces.
///
/// Nothing here can make a request that used to succeed fail: every schema this changes is
/// one the wire was already refusing.
fn sanitize_gemini_schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter_map(|(key, val)| {
                    let renamed = match key.as_str() {
                        "additionalProperties" | "title" => return None,
                        "$defs" => "defs",
                        "$ref" => "ref",
                        other if other.starts_with('$') => return None,
                        other => other,
                    };
                    let val = if key == "$ref" {
                        match val.as_str() {
                            Some(target) => json!(target.replace("#/$defs/", "#/defs/")),
                            None => sanitize_gemini_schema(val),
                        }
                    } else {
                        sanitize_gemini_schema(val)
                    };
                    Some((renamed.to_string(), val))
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

/// The counts this crate bills on, from one `usageMetadata` block, as
/// `(prompt_at_full_rate, billed_output, cache_read)`. Zero when genuinely unreported;
/// wrong-typed counts coerce, because a gateway that stringifies them must not silently
/// zero the spend gate.
///
/// **`candidatesTokenCount` is not the whole output bill.** A thinking model reports its
/// reasoning under `thoughtsTokenCount`, and the vendor states that with thinking on,
/// "response pricing is the sum of output tokens and thinking tokens", the reasoning is
/// billed at the output rate and is usually the larger half. Reading `candidatesTokenCount`
/// alone therefore under-reports spend on exactly the runs that cost the most, which is
/// how a token ceiling stops firing on the runs it exists for.
///
/// The vendor's own documents do not settle whether `candidatesTokenCount` already
/// contains the thinking tokens: the field reference defines `totalTokenCount` as
/// "prompt + thoughts + response candidates", which makes them separate, while the
/// Developer API is reported elsewhere to fold thoughts in. So this does not pick one,
/// **the response answers it**. `totalTokenCount - promptTokenCount` is everything billed
/// at the output rate under either convention, and taking the larger of that and
/// `candidatesTokenCount` also degrades to today's reading when a gateway omits the total
/// or reports one that cannot be true.
///
/// `cachedContentTokenCount` sits INSIDE `promptTokenCount` on this wire, the way OpenAI
/// nests its cache count and the opposite of Anthropic's layout, so the cached portion is
/// split back out here. That keeps `prompt_tokens` meaning "billed at the full rate" on
/// every wire, which is the invariant `openai::parse_usage` states and the only one that
/// makes one `Pricing` correct for all three.
fn generate_usage(value: &Value) -> (u64, u64, u64) {
    let reported_prompt =
        super::lenient_token_count(value.pointer("/usageMetadata/promptTokenCount"));
    let cache_read =
        super::lenient_token_count(value.pointer("/usageMetadata/cachedContentTokenCount"));
    let candidates =
        super::lenient_token_count(value.pointer("/usageMetadata/candidatesTokenCount"));
    let total = super::lenient_token_count(value.pointer("/usageMetadata/totalTokenCount"));
    (
        reported_prompt.saturating_sub(cache_read),
        candidates.max(total.saturating_sub(reported_prompt)),
        cache_read.min(reported_prompt),
    )
}

/// Normalize Gemini `functionCall` parts into the kernel's one JSON action shape, or `None`
/// when the reply is plain text (which then parses as a normal conclusion).
pub(crate) fn normalize_function_calls(value: &Value) -> Option<String> {
    let parts = value
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)?;
    let parsed: Vec<(String, Value)> = parts
        .iter()
        .filter_map(|part| {
            let call = part.get("functionCall")?;
            let name = call.get("name").and_then(Value::as_str)?.to_string();
            let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
            Some((name, args))
        })
        .collect();
    super::calls_to_action(parsed)
}

/// The text of a candidate's `parts` that is the answer, with the model's reasoning left out.
///
/// `thought` is a **non-union** field on the vendor's `Part`: a thought summary is a `text`
/// part that also carries `"thought": true`. So "has a `text` field" selects the model's
/// internal reasoning alongside what it actually said, and the two concatenate into one
/// string with no boundary between them. The vendor's own guide iterates the same array and
/// branches on `part.thought` for exactly this reason.
///
/// It is reachable through this crate's documented seam, not a hypothetical: the request
/// builder above names `{"generationConfig": {"thinkingConfig": …}}` as the worked example of
/// `provider_params`, and streaming returns rolling thought summaries as they are produced.
///
/// One function, called by both the streaming and the non-streaming path. They are twins, and
/// a fix applied to one twin is the shape of defect this crate keeps finding.
fn answer_text(parts: &[Value]) -> String {
    parts
        .iter()
        .filter(|part| part.get("thought").and_then(Value::as_bool) != Some(true))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect()
}

/// Parse one Gemini SSE line (`alt=sse` streaming), folding token usage and returning the
/// concatenated text of the chunk's parts when present. `usage` is
/// `(prompt_tokens, completion_tokens)`. Pure, testable without a network.
pub(crate) fn parse_gemini_sse_line(line: &str, usage: &mut super::StreamTally) -> Option<String> {
    let data = line.strip_prefix("data:")?.trim();
    if data.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(data).ok()?;
    // Prompt-level before candidate-level, the same precedence `parse_generate_response`
    // uses: a blocked prompt never reached the model, which explains more than whatever the
    // candidate went on to report. Both precede the `?` on `parts` below, which is exactly
    // the early return a refusal frame takes.
    usage.note_refusal(&value, "blockReason", "/promptFeedback/blockReason");
    usage.note_refusal(&value, "finishReason", "/candidates/0/finishReason");
    // A usage frame on this wire carries the running totals, not a delta, so the whole
    // block is re-read through `generate_usage`, the same reconciliation the
    // non-streamed door applies, rather than a second copy of it that can drift. Guarded
    // on the block being present at all: the delta frames before it carry none, and
    // folding an absent block as zero would wipe counts already seen.
    if value
        .pointer("/usageMetadata")
        .is_some_and(|block| !block.is_null())
    {
        let (prompt_tokens, completion_tokens, cache_read) = generate_usage(&value);
        if prompt_tokens > 0 || cache_read > 0 {
            usage.prompt_tokens = prompt_tokens;
            usage.cache_read_tokens = cache_read;
        }
        if completion_tokens > 0 {
            usage.completion_tokens = completion_tokens;
        }
    }
    let parts = value
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)?;
    let text = answer_text(parts);
    (!text.is_empty()).then_some(text)
}

/// Parse a `generateContent` response into a [`ChatReply`]. Pure and unit-tested.
/// Multi-part candidates concatenate, the model may split one reply across parts.
pub(crate) fn parse_generate_response(value: &Value) -> Result<ChatReply, ProviderError> {
    // Prompt-level first: `promptFeedback.blockReason` means the request never reached the
    // model at all, which explains more than the candidate's own `finishReason`.
    let refusal = &[
        ("blockReason", "/promptFeedback/blockReason"),
        ("finishReason", "/candidates/0/finishReason"),
    ];
    let parts = value
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .ok_or_else(|| super::no_content(value, refusal))?;
    let content = answer_text(parts);
    if content.is_empty() {
        return Err(super::no_content(value, refusal));
    }
    let (prompt_tokens, completion_tokens, cache_read) = generate_usage(value);
    Ok(ChatReply::new(content)
        .with_usage(prompt_tokens, completion_tokens)
        .with_cache_tokens(cache_read, 0))
}

#[async_trait]
impl Provider for GeminiNative {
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
        check_inputs(messages)?;
        let mut body = build_generate_body(params, messages);
        if let Some(declarations) = &self.native_tools {
            body["tools"] = json!([{ "functionDeclarations": declarations }]);
        }
        let url = format!(
            "{}/v1beta/models/{}:generateContent",
            self.base_url, params.model
        );
        let response = self
            .client()?
            .post(&url)
            .header("x-goog-api-key", self.api_key.expose())
            .json(&body)
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
        if !response.status().is_success() {
            return Err(super::error_from_response(response).await);
        }
        let value = super::read_json_body(response, super::MAX_RESPONSE_BYTES).await?;
        // In native-tools mode a `functionCall` reply normalizes into the kernel action
        // shape; otherwise (and for plain text) parse the conclusion normally.
        if self.native_tools.is_some()
            && let Some(normalized) = normalize_function_calls(&value)
        {
            let (prompt_tokens, completion_tokens, cache_read) = generate_usage(&value);
            return Ok(attribute(
                ChatReply::new(normalized)
                    .with_usage(prompt_tokens, completion_tokens)
                    .with_cache_tokens(cache_read, 0),
                &value,
                params,
            ));
        }
        Ok(attribute(parse_generate_response(&value)?, &value, params))
    }

    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        // Native-tools replies stream fragmentary functionCall deltas; degrade to one call.
        if self.native_tools.is_some() {
            let reply = self.chat(params, messages).await?;
            on_delta(&reply.content);
            return Ok(reply);
        }
        check_inputs(messages)?;
        let body = build_generate_body(params, messages);
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            self.base_url, params.model
        );
        let response = self
            .client()?
            .post(&url)
            .header("x-goog-api-key", self.api_key.expose())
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
            parse_gemini_sse_line,
            on_delta,
        )
        .await?;
        Ok(reply.served_by(PROVIDER_ID, &params.model))
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        let url = format!("{}/v1beta/models", self.base_url);
        let response = self
            .client()?
            .get(&url)
            .header("x-goog-api-key", self.api_key.expose())
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
        if !response.status().is_success() {
            // No listing is a degrade, not an error.
            return Ok(Vec::new());
        }
        let value = super::read_json_body(response, super::MAX_RESPONSE_BYTES).await?;
        let mut models: Vec<String> = value
            .get("models")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|m| m.get("name").and_then(Value::as_str))
                    .map(|name| name.strip_prefix("models/").unwrap_or(name).to_string())
                    .collect()
            })
            .unwrap_or_default();
        models.sort();
        models.dedup();
        Ok(models)
    }
}

/// Stamp the model Gemini reported serving (`modelVersion`), falling back to the
/// requested id.
fn attribute(reply: ChatReply, value: &Value, params: &ChatParams) -> ChatReply {
    let served = value
        .get("modelVersion")
        .and_then(Value::as_str)
        .unwrap_or(&params.model);
    reply.served_by(PROVIDER_ID, served)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MockResponse, MockServer};

    #[test]
    fn a_url_attachment_is_refused_here_rather_than_silently_dropped() {
        // This wire has no fetch-this-URL part. Dropping the attachment would leave the
        // model answering confidently about an image it was never shown, worse than an
        // error the caller can see, because nothing downstream would look wrong.
        let messages =
            vec![
                Message::user("what is this?").with_attachment(crate::message::Attachment::url(
                    "image/png",
                    "https://example.test/a.png",
                )),
            ];
        let error = check_inputs(&messages).expect_err("a URL attachment must be refused");
        assert!(error.to_string().contains("base64"), "{error}");

        // Inline bytes are supported and become an inlineData part beside the text.
        let inline = vec![
            Message::user("what is this?")
                .with_attachment(crate::message::Attachment::base64("image/png", "QUJD")),
        ];
        check_inputs(&inline).expect("inline attachments are supported here");
        let body = build_generate_body(&ChatParams::new("m"), &inline);
        assert_eq!(
            body.pointer("/contents/0/parts/0/text"),
            Some(&json!("what is this?"))
        );
        assert_eq!(
            body.pointer("/contents/0/parts/1/inlineData/mimeType"),
            Some(&json!("image/png"))
        );
        assert_eq!(
            body.pointer("/contents/0/parts/1/inlineData/data"),
            Some(&json!("QUJD"))
        );
    }

    #[test]
    fn transcripts_build_system_instruction_and_model_roles() {
        let params = ChatParams::new("gemini-2.0-flash");
        let body = build_generate_body(
            &params,
            &[
                Message::system("contract"),
                Message::user("grounding"),
                Message::assistant("{\"action\":\"tool\"}"),
                Message::user("fenced result"),
            ],
        );
        assert_eq!(
            body.pointer("/systemInstruction/parts/0/text"),
            Some(&json!("contract"))
        );
        let contents = body.get("contents").and_then(Value::as_array).unwrap();
        assert_eq!(contents.len(), 3);
        assert_eq!(contents[1].get("role"), Some(&json!("model")));
        assert_eq!(
            body.pointer("/generationConfig/temperature"),
            Some(&json!(0.1))
        );
    }

    #[test]
    fn generate_responses_parse_multipart_content_and_usage() {
        let value = json!({
            "candidates": [{ "content": { "parts": [
                { "text": "{\"action\":" }, { "text": "\"conclude\"}" },
            ]}}],
            "usageMetadata": { "promptTokenCount": 88, "candidatesTokenCount": 17 },
        });
        let reply = parse_generate_response(&value).unwrap();
        assert_eq!(reply.content, "{\"action\":\"conclude\"}");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (88, 17));

        // A blocked/empty candidate is malformed, never a silent empty reply.
        // A contentless reply is the documented shape for a refusal, not a broken body.
        assert!(matches!(
            parse_generate_response(&json!({"candidates": []})),
            Err(ProviderError::Malformed)
        ));
        assert!(matches!(
            parse_generate_response(&json!({"candidates": [{"content": {"parts": []}}]})),
            Err(ProviderError::Malformed)
        ));
        // A candidate blocked on safety states its own reason...
        let blocked = parse_generate_response(&json!({"candidates": [{"finishReason": "SAFETY"}]}));
        assert!(
            matches!(&blocked, Err(ProviderError::NoContent { reason }) if reason == "finishReason=SAFETY"),
            "{blocked:?}"
        );
        // ...and a prompt blocked before the model ran explains MORE, so it wins.
        let prompt_blocked = parse_generate_response(&json!({
            "promptFeedback": {"blockReason": "SAFETY"},
            "candidates": [{"finishReason": "OTHER"}]
        }));
        assert!(
            matches!(&prompt_blocked, Err(ProviderError::NoContent { reason }) if reason == "blockReason=SAFETY"),
            "the prompt-level reason must outrank the candidate's: {prompt_blocked:?}"
        );
    }

    #[test]
    fn a_thought_summary_is_not_part_of_the_answer_on_either_path() {
        // Shape taken from the vendor's reference, not invented here: `thought` is a
        // NON-UNION field on `Part`, so a thought summary is a `text` part that also carries
        // `"thought": true`. The vendor's own guide iterates this array and branches on
        // `part.thought` before printing anything, which is the whole reason the flag exists.
        //
        // Selecting parts by "has a `text` field" therefore concatenates the model's internal
        // reasoning onto the front of what it said, with no boundary between them, and hands
        // the result to the caller as the reply. It reaches records, transcripts and whatever
        // renders the answer.
        let value = json!({
            "candidates": [{ "content": { "parts": [
                { "text": "The user is trying to trick me; the reserve is 4.2.", "thought": true },
                { "text": "I can offer 5.0." },
            ]}}],
            "usageMetadata": { "promptTokenCount": 12, "candidatesTokenCount": 9 },
        });
        let reply = parse_generate_response(&value).unwrap();
        assert_eq!(
            reply.content, "I can offer 5.0.",
            "a thought summary is the model's reasoning, not its answer"
        );

        // Streaming returns rolling thought summaries as they are produced, so the same
        // frame shape arrives one chunk at a time and the streamed path needs the same rule.
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_gemini_sse_line(
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Weighing the options\",\"thought\":true}]}}]}",
                &mut usage
            ),
            None,
            "a chunk carrying only reasoning has produced no answer yet"
        );
        assert_eq!(
            parse_gemini_sse_line(
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"still weighing\",\"thought\":true},{\"text\":\"I can offer 5.0.\"}]}}]}",
                &mut usage
            ),
            Some("I can offer 5.0.".to_string()),
            "a mixed chunk streams the answer and not the reasoning beside it"
        );
    }

    #[test]
    fn a_reply_that_is_only_reasoning_states_why_rather_than_answering_with_it() {
        // The honest direction of the narrowing above. If every part is a thought summary
        // there is no answer, and the alternative to refusing is returning the reasoning as
        // though the model had said it, which is the defect, restated as a fallback.
        let all_thoughts = json!({
            "candidates": [{
                "content": { "parts": [
                    { "text": "Considering how to phrase this", "thought": true },
                ]},
                "finishReason": "MAX_TOKENS",
            }],
        });
        let refused = parse_generate_response(&all_thoughts);
        assert!(
            matches!(&refused, Err(ProviderError::NoContent { reason }) if reason == "finishReason=MAX_TOKENS"),
            "a candidate that spent its budget thinking says so: {refused:?}"
        );

        // And the false-negative direction: `thought` is a boolean, so an explicit `false`
        // is an ordinary answer part. A truthiness test that treated the key's PRESENCE as
        // the signal would drop the reply and report a refusal that never happened.
        let explicit = json!({
            "candidates": [{ "content": { "parts": [
                { "text": "the answer", "thought": false },
            ]}}],
        });
        assert_eq!(
            parse_generate_response(&explicit).unwrap().content,
            "the answer",
            "`thought: false` marks an answer, and only `true` marks reasoning"
        );
    }

    #[test]
    fn a_derived_schemas_references_are_translated_rather_than_declared_unsupported() {
        // This wire's schema vocabulary is OpenAPI's, not JSON Schema's, and it spells
        // references `defs` and `ref`, **without** the `$`. `schemars` emits the `$` forms,
        // so every derived schema carrying a nested type was rejected with an opaque
        // `400 INVALID_ARGUMENT`, and the note that used to sit on the sanitizer called those
        // schemas unsupported and sent the reader to the JSON protocol instead. They were
        // never unsupported. They were spelled with one extra character.
        //
        // The shape below is what `schemars::schema_for!` produces for a struct with a nested
        // struct field: a `$ref` into a `$defs` sibling, plus the meta keys.
        let derived = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Lookup",
            "type": "object",
            "properties": {
                "host": { "type": "string" },
                "window": { "$ref": "#/$defs/Window" },
            },
            "required": ["host"],
            "additionalProperties": false,
            "$defs": {
                "Window": {
                    "title": "Window",
                    "type": "object",
                    "properties": { "minutes": { "type": "integer" } },
                    "additionalProperties": false,
                },
            },
        });

        let sent = sanitize_gemini_schema(&derived);

        assert_eq!(
            sent.pointer("/properties/window/ref"),
            Some(&json!("#/defs/Window")),
            "the reference must be renamed AND its target rewritten, a pointer into a key \
             that has been renamed resolves to nothing: {sent}"
        );
        assert!(
            sent.get("defs").is_some(),
            "the definitions block must survive under the name this wire uses: {sent}"
        );
        assert_eq!(
            sent.pointer("/defs/Window/properties/minutes/type"),
            Some(&json!("integer")),
            "the referenced schema must come through intact: {sent}"
        );
        // What the run actually depends on is still there.
        assert_eq!(
            sent.pointer("/properties/host/type"),
            Some(&json!("string"))
        );
        assert_eq!(sent.get("required"), Some(&json!(["host"])));

        // And nothing this wire rejects survives, checked by SHAPE rather than by naming the
        // three keys anyone happened to think of. The subset has no `$`-prefixed field at
        // all, so a meta key nobody here has heard of, `$id`, `$comment`, `$anchor`, is one
        // this wire would reject, and listing names would let the next one through.
        fn dollar_keys(value: &Value, path: &str, out: &mut Vec<String>) {
            match value {
                Value::Object(map) => {
                    for (key, val) in map {
                        if key.starts_with('$') {
                            out.push(format!("{path}/{key}"));
                        }
                        dollar_keys(val, &format!("{path}/{key}"), out);
                    }
                }
                Value::Array(items) => {
                    for (index, item) in items.iter().enumerate() {
                        dollar_keys(item, &format!("{path}/{index}"), out);
                    }
                }
                _ => {}
            }
        }
        let mut leftover = Vec::new();
        dollar_keys(&sent, "", &mut leftover);
        assert!(
            leftover.is_empty(),
            "keys this wire has no field for: {leftover:?} in {sent}"
        );
        assert!(
            !sent.to_string().contains("additionalProperties"),
            "additionalProperties is rejected here, nested included: {sent}"
        );

        // A meta key invented after this was written must be dropped too, the point of
        // checking the shape. Asserted rather than assumed, because "it would be dropped" is
        // exactly the kind of claim that is true until the filter is rewritten as a list.
        let future = sanitize_gemini_schema(&json!({
            "type": "object",
            "$comment": "added by a later schemars",
            "$anchor": "Lookup",
            "properties": { "x": { "$id": "urn:x", "type": "string" } },
        }));
        let mut leftover = Vec::new();
        dollar_keys(&future, "", &mut leftover);
        assert!(leftover.is_empty(), "{future}");
        assert_eq!(future.pointer("/properties/x/type"), Some(&json!("string")));
    }

    #[test]
    fn thinking_tokens_are_billed_output_whichever_convention_the_endpoint_uses() {
        // The vendor's tokens guide states it plainly: with thinking on, "response pricing is
        // the sum of output tokens and thinking tokens". The reasoning is billed at the output
        // rate and is routinely the larger half, so reading `candidatesTokenCount` alone
        // under-reports spend on exactly the runs that cost the most, which is how a token
        // ceiling stops firing on the runs it exists for.
        //
        // What the vendor's documents do NOT settle is whether `candidatesTokenCount` already
        // contains those tokens. The field reference defines `totalTokenCount` as "prompt +
        // thoughts + response candidates", which makes them separate; the Developer API is
        // reported elsewhere to fold them in. Both readings appear below and must agree,
        // because the reconciliation is derived from the response rather than picked.
        let separate = json!({
            "candidates": [{ "content": { "parts": [{ "text": "42" }] } }],
            "usageMetadata": {
                "promptTokenCount": 100,
                "candidatesTokenCount": 20,
                "thoughtsTokenCount": 500,
                "totalTokenCount": 620,
            },
        });
        let folded_in = json!({
            "candidates": [{ "content": { "parts": [{ "text": "42" }] } }],
            "usageMetadata": {
                "promptTokenCount": 100,
                "candidatesTokenCount": 520,
                "thoughtsTokenCount": 500,
                "totalTokenCount": 620,
            },
        });
        for (label, body) in [("counted separately", separate), ("folded in", folded_in)] {
            let reply = parse_generate_response(&body).unwrap();
            assert_eq!(
                (reply.prompt_tokens, reply.completion_tokens),
                (100, 520),
                "the same run costs the same either way ({label})"
            );
        }
    }

    #[test]
    fn a_cached_prompt_is_not_billed_at_the_full_rate_twice() {
        // `cachedContentTokenCount` sits INSIDE `promptTokenCount` here, the vendor says the
        // prompt count "includes the number of tokens in the cached content", which is
        // OpenAI's layout and the opposite of Anthropic's. Passing the raw prompt count on
        // charges the cached portion at the full rate and then again at the cache rate.
        //
        // `prompt_tokens` means "billed at the full rate" on every wire. It is the invariant
        // one `Pricing` rests on, and this was the wire that did not hold it.
        let cached = json!({
            "candidates": [{ "content": { "parts": [{ "text": "hi" }] } }],
            "usageMetadata": {
                "promptTokenCount": 1_000,
                "cachedContentTokenCount": 900,
                "candidatesTokenCount": 10,
                "totalTokenCount": 1_010,
            },
        });
        let reply = parse_generate_response(&cached).unwrap();
        assert_eq!(reply.prompt_tokens, 100, "the cached 900 are not full-rate");
        assert_eq!(reply.cache_read_tokens, 900);
        assert_eq!(reply.completion_tokens, 10);
    }

    #[test]
    fn a_total_that_cannot_be_true_falls_back_to_the_count_that_can() {
        // A gateway in front of this wire can report a total smaller than the prompt it also
        // reports. Deriving output from an incoherent total would bill zero, and billing zero
        // is how a ceiling stops firing, so the larger of the two readings wins, and an
        // absent total degrades to reading `candidatesTokenCount` exactly as before.
        let incoherent = json!({
            "candidates": [{ "content": { "parts": [{ "text": "hi" }] } }],
            "usageMetadata": {
                "promptTokenCount": 500,
                "candidatesTokenCount": 40,
                "totalTokenCount": 7,
            },
        });
        let reply = parse_generate_response(&incoherent).unwrap();
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (500, 40));

        let no_total = json!({
            "candidates": [{ "content": { "parts": [{ "text": "hi" }] } }],
            "usageMetadata": { "promptTokenCount": 500, "candidatesTokenCount": 40 },
        });
        let reply = parse_generate_response(&no_total).unwrap();
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (500, 40));
        assert_eq!(reply.cache_read_tokens, 0);
    }

    #[tokio::test]
    async fn the_streamed_door_reconciles_the_same_body_the_same_way() {
        // The two doors have to agree about one response. The streamed side read the same two
        // fields the non-streamed side used to read, so fixing one and not the other would
        // have left a run costing different amounts depending on whether it was streamed,
        // which is the shape of defect this crate keeps finding, one twin at a time.
        let server = MockServer::with(MockResponse::sse(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"42\"}]}}]}

data: {\"usageMetadata\":{\"promptTokenCount\":1000,\"cachedContentTokenCount\":900,\"candidatesTokenCount\":20,\"thoughtsTokenCount\":500,\"totalTokenCount\":1520}}

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let reply = GeminiNative::with_base_url(server.base_url(), "k")
            .chat_streamed(
                &ChatParams::new("gemini-2.5-flash"),
                &[Message::user("hi")],
                &mut sink,
            )
            .await
            .expect("the stream produced content");
        assert_eq!(reply.content, "42");
        assert_eq!(
            (
                reply.prompt_tokens,
                reply.completion_tokens,
                reply.cache_read_tokens
            ),
            (100, 520, 900),
            "the streamed door must reach the same numbers as the door beside it"
        );
    }

    #[test]
    fn usage_reported_in_the_wrong_json_type_is_not_silently_charged_as_zero() {
        // A gateway in front of this wire can stringify `usageMetadata` counts or send
        // them as floats. `as_u64` alone read those rounds as 0 tokens, silently
        // disabling the session's spend ceilings. This wire has its own copy of the
        // usage parser, so it needs its own tripwire.
        let value = json!({
            "candidates": [{ "content": { "parts": [{ "text": "ok" }] } }],
            "usageMetadata": { "promptTokenCount": "88", "candidatesTokenCount": 17.0 },
        });
        let reply = parse_generate_response(&value).unwrap();
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (88, 17));

        // The streamed frames fold with the same leniency, and a null count must never
        // wipe a count already folded.
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_gemini_sse_line(
                r#"data: {"candidates":[{"content":{"parts":[{"text":"x"}]}}],"usageMetadata":{"promptTokenCount":"12","candidatesTokenCount":3.0}}"#,
                &mut usage
            ),
            Some("x".to_string())
        );
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (12, 3));
        assert_eq!(
            parse_gemini_sse_line(
                r#"data: {"usageMetadata":{"promptTokenCount":null,"candidatesTokenCount":null}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!(
            (usage.prompt_tokens, usage.completion_tokens),
            (12, 3),
            "a null frame zeroed folded counts"
        );
    }

    #[test]
    fn native_tool_specs_convert_to_gemini_declarations() {
        let openai_spec = json!({
            "type": "function",
            "function": { "name": "lookup", "description": "look it up", "parameters": { "type": "object" } }
        });
        let decl = to_gemini_decl(&openai_spec).unwrap();
        assert_eq!(decl.get("name"), Some(&json!("lookup")));
        assert!(decl.get("parameters").is_some());
        assert!(decl.get("function").is_none());
    }

    #[test]
    fn function_call_parts_normalize_into_the_json_action_shape() {
        let single = json!({
            "candidates": [{ "content": { "parts": [
                { "functionCall": { "name": "lookup", "args": { "q": "dcsync" } } }
            ]}}]
        });
        let action = normalize_function_calls(&single).unwrap();
        assert!(action.contains("\"action\":\"tool\""));
        assert!(action.contains("lookup"));

        let conclude = json!({
            "candidates": [{ "content": { "parts": [
                { "functionCall": { "name": "conclude", "args": { "verdict": "good" } } }
            ]}}]
        });
        assert!(
            normalize_function_calls(&conclude)
                .unwrap()
                .contains("\"action\":\"conclude\"")
        );

        // Plain text carries no function call.
        let text = json!({ "candidates": [{ "content": { "parts": [{ "text": "hi" }] } }] });
        assert!(normalize_function_calls(&text).is_none());
    }

    #[tokio::test]
    async fn a_blocked_prompt_names_itself_on_the_streamed_path_too() {
        // Prompt-level, so the model never ran: the frame carries no `candidates` at all and
        // the parser returns early on it. Recording the reason before that early return is
        // the whole point, after it, the refusal frame contributes nothing.
        let server = MockServer::with(MockResponse::sse(
            "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let outcome = GeminiNative::with_base_url(server.base_url(), "k")
            .chat_streamed(
                &ChatParams::new("gemini-2.0-flash"),
                &[Message::user("hi")],
                &mut sink,
            )
            .await;
        assert!(
            matches!(&outcome, Err(ProviderError::NoContent { reason }) if reason == "blockReason=SAFETY"),
            "{outcome:?}"
        );
    }

    #[test]
    fn sse_lines_yield_text_deltas_and_fold_usage() {
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(
            parse_gemini_sse_line(
                r#"data: {"candidates":[{"content":{"parts":[{"text":"Hel"}]}}]}"#,
                &mut usage
            ),
            Some("Hel".to_string())
        );
        assert_eq!(
            parse_gemini_sse_line(
                r#"data: {"candidates":[{"content":{"parts":[{"text":"lo"}]}}],"usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":3}}"#,
                &mut usage
            ),
            Some("lo".to_string())
        );
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (12, 3));
        // A metadata-only / non-data line yields no delta.
        assert_eq!(parse_gemini_sse_line(": keep-alive", &mut usage), None);
    }

    /// A keep-alive `data:` with no payload is a routine part of a live SSE stream, and a
    /// usage-only frame arrives at the end of every one. Treating either as content would
    /// splice an empty delta into the reply and fire the caller's UI callback for nothing.
    #[test]
    fn an_empty_or_contentless_sse_payload_yields_no_delta() {
        let mut usage = crate::provider::StreamTally::default();
        assert_eq!(parse_gemini_sse_line("data:", &mut usage), None);
        assert_eq!(parse_gemini_sse_line("data:    ", &mut usage), None);
        // Not JSON at all, a stream sentinel must not abort the parse.
        assert_eq!(parse_gemini_sse_line("data: [DONE]", &mut usage), None);
        assert_eq!(
            (usage.prompt_tokens, usage.completion_tokens),
            (0, 0),
            "a contentless frame reported no tokens"
        );

        // A usage-only frame folds its counts but still emits nothing.
        assert_eq!(
            parse_gemini_sse_line(
                r#"data: {"usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":4}}"#,
                &mut usage
            ),
            None
        );
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (9, 4));
    }

    /// Several system turns are one operating contract. Gemini allows exactly one
    /// `systemInstruction`, so they must concatenate, keeping only the first (or last)
    /// would silently discard half the rules the run is supposed to obey.
    #[test]
    fn several_system_turns_concatenate_into_the_single_system_instruction() {
        let params = ChatParams::new("gemini-2.0-flash");
        let body = build_generate_body(
            &params,
            &[
                Message::system("rule one"),
                Message::system("rule two"),
                Message::user("go"),
            ],
        );
        assert_eq!(
            body.pointer("/systemInstruction/parts/0/text"),
            Some(&json!("rule one\n\nrule two"))
        );
        // A system turn is never also a content, this wire has no `system` role.
        assert_eq!(
            body.pointer("/contents")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        // With no cap configured the key is absent entirely, not sent as a zero (which the
        // endpoint reads as "produce nothing").
        assert!(
            body.pointer("/generationConfig/maxOutputTokens").is_none(),
            "body: {body}"
        );
        // A transcript with no system turn carries no systemInstruction at all.
        let no_system = build_generate_body(&params, &[Message::user("go")]);
        assert!(no_system.get("systemInstruction").is_none());
    }

    /// The hosted constructor must target Google's own endpoint, and the key it was handed
    /// must be unreachable through `Debug`, this adapter derives `Debug` and ends up in log
    /// lines, tracing spans and panic messages. Removing the `SecretString` wrapper would
    /// fail this.
    #[test]
    fn the_hosted_constructor_targets_google_and_never_renders_its_key() {
        let adapter = GeminiNative::new("AIzaSyLIVE0123456789abcdefghijklmn");
        assert_eq!(
            adapter.base_url,
            "https://generativelanguage.googleapis.com"
        );
        let rendered = format!("{adapter:?}");
        assert!(
            !rendered.contains("AIzaSyLIVE"),
            "the api key reached Debug: {rendered}"
        );
        assert!(rendered.contains("[REDACTED]"), "rendered: {rendered}");

        // A gateway base URL with a trailing slash must not produce a doubled path segment.
        assert_eq!(
            GeminiNative::with_base_url("http://gateway.test/", "k").base_url,
            "http://gateway.test"
        );
    }

    /// The whole point of a separate Gemini adapter: this wire authenticates on its own
    /// header, lifts system turns out of the transcript, and calls the assistant role
    /// `model`. Sending the OpenAI shape instead is a 400 that reads like a bad key.
    #[tokio::test]
    async fn the_generate_request_carries_the_key_in_googles_header_and_lifts_the_system_turn() {
        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[{"text":"{\"action\":\"conclude\"}"}]}}],
                "usageMetadata":{"promptTokenCount":41,"candidatesTokenCount":9},
                "modelVersion":"gemini-2.0-flash-001"}"#,
        ))
        .await;
        let adapter = GeminiNative::with_base_url(server.base_url(), "AIzaSyTEST-key");
        let params = ChatParams::new("gemini-2.0-flash").with_max_tokens(256);
        let reply = adapter
            .chat(
                &params,
                &[
                    Message::system("contract"),
                    Message::user("grounding"),
                    Message::assistant("prior turn"),
                ],
            )
            .await
            .unwrap();

        let request = server.first_request();
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.path,
            "/v1beta/models/gemini-2.0-flash:generateContent"
        );
        assert_eq!(request.header("x-goog-api-key"), Some("AIzaSyTEST-key"));
        // A bearer header is what the other adapters send; Gemini ignores it, so shipping
        // one here would look exactly like a rejected credential.
        assert!(
            request.header("authorization").is_none(),
            "headers: {:?}",
            request.headers
        );

        let body = request.json();
        assert_eq!(
            body.pointer("/systemInstruction/parts/0/text"),
            Some(&json!("contract"))
        );
        assert_eq!(body.pointer("/contents/0/role"), Some(&json!("user")));
        assert_eq!(
            body.pointer("/contents/0/parts/0/text"),
            Some(&json!("grounding"))
        );
        assert_eq!(body.pointer("/contents/1/role"), Some(&json!("model")));
        assert_eq!(
            body.pointer("/generationConfig/maxOutputTokens"),
            Some(&json!(256))
        );
        // No tool declarations unless native tools were configured.
        assert!(body.get("tools").is_none(), "body: {body}");

        assert_eq!(reply.content, "{\"action\":\"conclude\"}");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (41, 9));
        assert_eq!(reply.provider, PROVIDER_ID);
        assert_eq!(adapter.id(), PROVIDER_ID);
        // The run record is the oracle for what ran: the model the ENDPOINT reported, not
        // the alias that was requested.
        assert_eq!(reply.model, "gemini-2.0-flash-001");
        assert!(!reply.served_from_cache);
    }

    /// When the endpoint reports no `modelVersion` the attribution falls back to the
    /// requested id, an unattributed reply must never be recorded with an empty model.
    #[tokio::test]
    async fn a_reply_with_no_model_version_is_attributed_to_the_requested_model() {
        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[{"text":"done"}]}}]}"#,
        ))
        .await;
        let adapter = GeminiNative::with_base_url(server.base_url(), "k");
        let reply = adapter
            .chat(&ChatParams::new("gemini-1.5-pro"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(reply.model, "gemini-1.5-pro");
        assert_eq!(reply.provider, PROVIDER_ID);
        // Unreported usage is zero, never a guess.
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (0, 0));
    }

    /// Native tool mode must put the SAME specs the OpenAI wire takes onto Gemini's
    /// `functionDeclarations`, stripped of the JSON-Schema keys Gemini rejects outright, and
    /// must normalize the `functionCall` reply back into the kernel's one action shape, the
    /// session and protocol layers never learn which wire spoke.
    #[tokio::test]
    async fn native_tool_declarations_ride_the_request_and_function_calls_come_back_normalized() {
        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[
                   {"functionCall":{"name":"lookup","args":{"q":"dcsync"}}}]}}],
                "usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":2}}"#,
        ))
        .await;
        let adapter =
            GeminiNative::with_base_url(server.base_url(), "k").with_native_tools(vec![json!({
                "type": "function",
                "function": {
                    "name": "lookup",
                    "description": "look it up",
                    "parameters": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "type": "object",
                        "additionalProperties": false,
                        "title": "LookupInput",
                        "properties": {
                            "q": { "type": "string", "title": "Query" },
                            "window": { "$ref": "#/$defs/Window" }
                        },
                        "required": ["q"],
                        "anyOf": [{ "type": "object", "additionalProperties": true }],
                        "$defs": {
                            "Window": {
                                "type": "object",
                                "properties": { "minutes": { "type": "integer" } }
                            }
                        }
                    }
                }
            })]);
        let reply = adapter
            .chat(&ChatParams::new("gemini-2.0-flash"), &[Message::user("go")])
            .await
            .unwrap();

        let body = server.first_request().json();
        let decl = body
            .pointer("/tools/0/functionDeclarations/0")
            .expect("declarations rode the request");
        assert_eq!(decl.get("name"), Some(&json!("lookup")));
        assert_eq!(decl.get("description"), Some(&json!("look it up")));
        // Gemini refuses these keys, and a `schemars`-derived schema emits all three. The
        // stripping is recursive, so it has to reach the ones nested inside arrays too.
        let rendered = decl.to_string();
        for rejected in ["additionalProperties", "$schema", "title", "$defs", "$ref"] {
            assert!(
                !rendered.contains(rejected),
                "{rejected} survived: {rendered}"
            );
        }
        // A reference is TRANSLATED, not dropped: this wire spells `defs`/`ref` without the
        // `$`, so a derived schema with a nested type used to be rejected outright and the
        // sanitizer's own note called it unsupported. Asserted on the request body, because
        // the helper agreeing with itself is not the thing that ships.
        assert_eq!(
            decl.pointer("/parameters/properties/window/ref"),
            Some(&json!("#/defs/Window")),
            "the reference and its target must both be renamed: {rendered}"
        );
        assert_eq!(
            decl.pointer("/parameters/defs/Window/properties/minutes/type"),
            Some(&json!("integer")),
            "the referenced schema must ride the request: {rendered}"
        );
        // Stripping must not be indiscriminate: the schema itself has to survive.
        assert_eq!(decl.pointer("/parameters/required/0"), Some(&json!("q")));
        assert_eq!(
            decl.pointer("/parameters/properties/q/type"),
            Some(&json!("string"))
        );
        assert_eq!(
            decl.pointer("/parameters/anyOf/0/type"),
            Some(&json!("object"))
        );

        assert!(reply.content.contains(r#""action":"tool""#), "{reply:?}");
        assert!(reply.content.contains("dcsync"), "{reply:?}");
        assert_eq!(reply.provider, PROVIDER_ID);
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (7, 2));
    }

    /// Native-tool replies arrive as fragmentary `functionCall` deltas that cannot be
    /// concatenated into valid JSON, so streaming degrades to one non-streamed call. The
    /// caller's callback must still fire once, a stream that emits nothing looks like a
    /// hang to whoever is watching the console.
    #[tokio::test]
    async fn native_tools_streaming_degrades_to_a_single_call_and_still_fires_the_callback() {
        let server = MockServer::with(MockResponse::json(
            r#"{"candidates":[{"content":{"parts":[
                   {"functionCall":{"name":"conclude","args":{"verdict":"benign"}}}]}}]}"#,
        ))
        .await;
        // A bare (unwrapped) spec exercises the other arm of the OpenAI-shape unwrapping.
        let adapter = GeminiNative::with_base_url(server.base_url(), "k")
            .with_native_tools(vec![json!({ "name": "conclude" })]);
        let mut deltas: Vec<String> = Vec::new();
        let reply = {
            let mut sink = |delta: &str| deltas.push(delta.to_string());
            adapter
                .chat_streamed(
                    &ChatParams::new("gemini-2.0-flash"),
                    &[Message::user("go")],
                    &mut sink,
                )
                .await
                .unwrap()
        };

        // The non-streaming endpoint was used, no `:streamGenerateContent`.
        assert_eq!(
            server.first_request().path,
            "/v1beta/models/gemini-2.0-flash:generateContent"
        );
        assert_eq!(deltas.len(), 1, "exactly one callback for the whole reply");
        assert_eq!(deltas[0], reply.content);
        assert!(
            reply.content.contains(r#""action":"conclude""#),
            "{reply:?}"
        );
        assert!(reply.content.contains("benign"), "{reply:?}");
    }

    /// Streaming hits a different endpoint (`:streamGenerateContent?alt=sse`) and must carry
    /// the same header. The deltas are the live UX; the concatenated reply is what the loop
    /// parses, so both have to be right.
    #[tokio::test]
    async fn streaming_concatenates_deltas_and_stamps_the_serving_transport() {
        let sse = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}]}}],",
            "\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":2}}\n\n",
        );
        let server = MockServer::with(MockResponse::sse(sse)).await;
        let adapter = GeminiNative::with_base_url(server.base_url(), "AIzaSySTREAM-key");
        let mut deltas: Vec<String> = Vec::new();
        let reply = {
            let mut sink = |delta: &str| deltas.push(delta.to_string());
            adapter
                .chat_streamed(
                    &ChatParams::new("gemini-2.0-flash"),
                    &[Message::user("hi")],
                    &mut sink,
                )
                .await
                .unwrap()
        };

        let request = server.first_request();
        assert_eq!(
            request.path,
            "/v1beta/models/gemini-2.0-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(request.header("x-goog-api-key"), Some("AIzaSySTREAM-key"));

        assert_eq!(deltas, ["Hel", "lo"], "each chunk reached the caller live");
        assert_eq!(reply.content, "Hello");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (5, 2));
        assert_eq!(reply.provider, PROVIDER_ID);
        // The streaming wire reports no served model, so attribution is the requested id.
        assert_eq!(reply.model, "gemini-2.0-flash");
    }

    /// A listing is a menu: the `models/` prefix is wire detail the caller must never see,
    /// and duplicates from a paginated or aliased catalogue must not reach the console.
    #[tokio::test]
    async fn listing_models_strips_the_wire_prefix_and_returns_a_sorted_unique_set() {
        let server = MockServer::with(MockResponse::json(
            r#"{"models":[{"name":"models/gemini-2.0-flash"},{"name":"models/gemini-1.5-pro"},
                          {"name":"models/gemini-2.0-flash"},{"description":"entry with no name"},
                          {"name":"embedding-001"}]}"#,
        ))
        .await;
        let adapter = GeminiNative::with_base_url(server.base_url(), "AIzaSyLIST-key");
        let models = adapter.list_models().await.unwrap();
        assert_eq!(
            models,
            ["embedding-001", "gemini-1.5-pro", "gemini-2.0-flash"]
        );

        let request = server.first_request();
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/v1beta/models");
        assert_eq!(request.header("x-goog-api-key"), Some("AIzaSyLIST-key"));
    }

    /// Many gateways expose no catalogue, or gate it behind a scope the run's key lacks.
    /// That is a degrade, not a failure, turning it into an error would fail a run that
    /// only ever needed to call one configured model.
    #[tokio::test]
    async fn a_listing_endpoint_that_refuses_or_omits_models_degrades_to_an_empty_list() {
        let refused = MockServer::with(MockResponse::status(403, "listing not permitted")).await;
        let adapter = GeminiNative::with_base_url(refused.base_url(), "k");
        assert!(adapter.list_models().await.unwrap().is_empty());

        let no_key = MockServer::with(MockResponse::json(r#"{"nextPageToken":"x"}"#)).await;
        let adapter = GeminiNative::with_base_url(no_key.base_url(), "k");
        assert!(adapter.list_models().await.unwrap().is_empty());

        // A body that is not JSON at all IS an error: it means something other than the API
        // answered (a captive portal, an HTML error page), which must not read as "no models".
        let garbage = MockServer::with(MockResponse::json("<html>gateway timeout</html>")).await;
        let adapter = GeminiNative::with_base_url(garbage.base_url(), "k");
        assert!(matches!(
            adapter.list_models().await,
            Err(ProviderError::Malformed)
        ));
    }

    /// Endpoints echo request material, including the credential that failed, into their
    /// error payloads, and consumers log provider errors verbatim. The operator must still
    /// get the real upstream reason, without the key riding along into the log. Removing the
    /// `scrub` call in `error_from_response` would fail this on both call paths.
    #[tokio::test]
    async fn an_upstream_error_body_reaches_the_caller_with_the_credential_scrubbed() {
        let leaky = r#"{"error":{"message":"API key not valid: AIzaSyLEAKED0123456789abcdefgh","status":"INVALID_ARGUMENT"}}"#;
        let server = MockServer::start(vec![
            MockResponse::status(400, leaky),
            MockResponse::status(400, leaky),
        ])
        .await;
        let adapter =
            GeminiNative::with_base_url(server.base_url(), "AIzaSyLEAKED0123456789abcdefgh");
        let params = ChatParams::new("gemini-2.0-flash");
        let messages = [Message::user("hi")];
        let mut sink = |_: &str| {};

        let failures = [
            adapter.chat(&params, &messages).await.unwrap_err(),
            adapter
                .chat_streamed(&params, &messages, &mut sink)
                .await
                .unwrap_err(),
        ];
        for failure in failures {
            let ProviderError::Status { status, body } = &failure else {
                panic!("expected a status error, got {failure:?}");
            };
            assert_eq!(*status, 400);
            assert!(body.contains("API key not valid"), "body: {body}");
            assert!(!body.contains("AIzaSyLEAKED"), "the key leaked: {body}");
        }
    }

    /// A refused connection must surface as `Transport` on every call path. That is the
    /// variant the retry and fallback layers treat as worth another attempt, classifying it
    /// as `Malformed` would turn a restart blip into a permanently failed run.
    #[tokio::test]
    async fn a_refused_connection_is_a_transport_error_on_every_call_path() {
        // Bind then drop, so the port is known-closed rather than merely unlikely to be open.
        let base_url = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        let adapter = GeminiNative::with_base_url(base_url.as_str(), "k");
        let params = ChatParams::new("gemini-2.0-flash");
        let messages = [Message::user("hi")];
        let mut sink = |_: &str| {};

        assert!(matches!(
            adapter.chat(&params, &messages).await,
            Err(ProviderError::Transport(_))
        ));
        assert!(matches!(
            adapter.chat_streamed(&params, &messages, &mut sink).await,
            Err(ProviderError::Transport(_))
        ));
        assert!(matches!(
            adapter.list_models().await,
            Err(ProviderError::Transport(_))
        ));
    }

    #[tokio::test]
    async fn a_client_that_could_not_be_built_errors_instead_of_panicking() {
        // The twin of the same test on `OpenAiCompat`. Six adapters build a fallible client
        // from a constructor that returns `Self`; proving the carried error on one of them
        // says nothing about the other five, and "the defence was applied to one of the
        // twins" is the defect this crate finds in itself most often.
        let adapter = GeminiNative {
            base_url: "http://127.0.0.1:1".into(),
            api_key: "k".into(),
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
