//! The Azure OpenAI adapter: the OpenAI response shape behind Azure's request routing.
//!
//! The differences it absorbs: the URL is
//! `{endpoint}/openai/deployments/{deployment}/chat/completions?api-version=…`, auth is
//! the `api-key` header (not a bearer token), and the model is selected by the
//! **deployment name in the URL**, the body carries no `model` field and
//! [`ChatParams::model`] is ignored on the wire (it still keys caches and records).
//! Responses are the standard chat-completions shape, so parsing is shared with
//! [`OpenAiCompat`](super::openai::OpenAiCompat).

use super::BuildHttpClient;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::openai::{normalize_tool_calls, parse_chat_response, parse_sse_line, parse_usage};
use super::{ChatParams, ChatReply, Provider, ProviderError};
use crate::message::Message;
use crate::secret::SecretString;

/// This adapter's [`Provider::id`].
pub const PROVIDER_ID: &str = "azure_openai";

/// The default `api-version` query parameter, a stable GA version; override with
/// [`AzureOpenAi::with_api_version`] when your resource requires another.
const DEFAULT_API_VERSION: &str = "2024-06-01";

/// An Azure OpenAI resource + deployment.
///
/// # Examples
///
/// ```
/// use polarstrike_agentic::provider::azure::AzureOpenAi;
///
/// // The deployment, not a model id, selects what serves the call.
/// let provider = AzureOpenAi::new(
///     "https://my-resource.openai.azure.com",
///     "gpt-4o-prod",
///     std::env::var("AZURE_OPENAI_KEY").unwrap_or_default(),
/// );
/// ```
#[derive(Debug, Clone)]
pub struct AzureOpenAi {
    endpoint: String,
    deployment: String,
    api_key: SecretString,
    api_version: String,
    http: Result<reqwest::Client, String>,
    native_tools: Option<Vec<Value>>,
}

impl AzureOpenAi {
    /// An adapter for `endpoint` (e.g. `https://my-resource.openai.azure.com`) and the
    /// named `deployment`. The key is required, Azure has no keyless mode on this wire.
    pub fn new(
        endpoint: impl Into<String>,
        deployment: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build_http_client();
        Self {
            endpoint: endpoint.into().trim_end_matches('/').to_string(),
            deployment: deployment.into(),
            api_key: SecretString::new(api_key.into()),
            api_version: DEFAULT_API_VERSION.to_string(),
            http,
            native_tools: None,
        }
    }

    /// Override the `api-version` query parameter.
    #[must_use]
    pub fn with_api_version(mut self, version: impl Into<String>) -> Self {
        self.api_version = version.into();
        self
    }

    /// Switch to native tool-calling. Azure speaks the OpenAI wire, so pass the same specs
    /// ([`ToolRegistry::native_specs`](crate::tool::ToolRegistry::native_specs) +
    /// [`conclude_function_spec`](super::openai::conclude_function_spec)), they ride as
    /// `tools` and `tool_calls` replies normalize into the kernel action shape unchanged.
    #[must_use]
    pub fn with_native_tools(mut self, specs: Vec<Value>) -> Self {
        self.native_tools = Some(specs);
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

    pub(crate) fn chat_url(&self) -> String {
        format!(
            "{}/openai/deployments/{}/chat/completions?api-version={}",
            self.endpoint, self.deployment, self.api_version
        )
    }

    /// Stamp the attribution: the response's `model` when Azure reports one, otherwise the
    /// bound deployment. [`ChatParams::model`] is deliberately not consulted, it never
    /// reaches the wire on this transport, so recording it would be a fabricated fact.
    fn attribute(&self, reply: ChatReply, value: &Value) -> ChatReply {
        let served = value
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&self.deployment);
        reply.served_by(PROVIDER_ID, served)
    }
}

#[async_trait]
impl Provider for AzureOpenAi {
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
            "messages": super::openai_messages(messages),
        });
        if let Some(max) = params.max_tokens {
            body["max_tokens"] = json!(max);
        }
        if let Some(specs) = &self.native_tools {
            body["tools"] = json!(specs);
        }
        super::finalize_body(&mut body, params);
        let response = self
            .client()?
            .post(self.chat_url())
            .header("api-key", self.api_key.expose())
            .json(&body)
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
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
            return Ok(self.attribute(reply, &value));
        }
        Ok(self.attribute(parse_chat_response(&value)?, &value))
    }

    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        // Native-tools replies stream fragmentary tool_call deltas; degrade to one callback.
        if self.native_tools.is_some() {
            let reply = self.chat(params, messages).await?;
            on_delta(&reply.content);
            return Ok(reply);
        }
        super::check_attachments(messages)?;
        let mut body = json!({
            "messages": super::openai_messages(messages),
            "stream": true,
            // Ask for the final usage chunk in the stream (Azure omits it otherwise).
            "stream_options": { "include_usage": true },
        });
        if let Some(max) = params.max_tokens {
            body["max_tokens"] = json!(max);
        }
        super::finalize_body(&mut body, params);
        let response = self
            .client()?
            .post(self.chat_url())
            .header("api-key", self.api_key.expose())
            .json(&body)
            .send()
            .await
            .map_err(|error| super::transport_error(&error))?;
        if !response.status().is_success() {
            return Err(super::error_from_response(response).await);
        }
        // Azure speaks the OpenAI SSE wire, so the OpenAI line parser applies verbatim.
        let reply = super::stream_sse(
            response,
            super::MAX_RESPONSE_BYTES,
            parse_sse_line,
            on_delta,
        )
        .await?;
        Ok(reply.served_by(PROVIDER_ID, &self.deployment))
    }

    /// Azure exposes deployments, not a model listing, the deployment this adapter is
    /// bound to is the whole answer.
    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        Ok(vec![self.deployment.clone()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MockResponse, MockServer};

    /// A fake credential, distinctive enough that any leak is unambiguous in a failure
    /// message. It is not a credential to anything.
    const TEST_KEY: &str = "azure-NEVER-LOG-THIS-0123456789abcdef";

    /// The deployment every transport test binds to, so the URL assertion and the
    /// attribution assertion are talking about the same name.
    const DEPLOYMENT: &str = "gpt-4o-prod";

    /// A chat-completions body that echoes `model` and reports usage.
    fn completion_reply(model: &str) -> String {
        json!({
            "id": "chatcmpl-1",
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "{\"action\":\"conclude\"}" },
                "finish_reason": "stop",
            }],
            "usage": { "prompt_tokens": 41, "completion_tokens": 9 },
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

    #[tokio::test]
    async fn the_requested_model_never_reaches_this_wire() {
        // Azure routes by DEPLOYMENT in the URL, so `ChatParams::model` is deliberately not
        // consulted, the doc on `attribute` says it "never reaches the wire on this
        // transport, so recording it would be a fabricated fact".
        //
        // Both halves are worth pinning. If the model leaked into the body, Azure would
        // receive a field it did not ask for on a route that already fixes the model. And if
        // attribution fell back to `params.model` rather than the deployment, every step
        // record would name a model this transport never asked for, the exact fabricated
        // fact the doc rules out, and invisible because it looks like a correct answer.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"hi"}}]}"#,
        ))
        .await;
        let adapter = AzureOpenAi::new(server.base_url(), "prod-deployment", "key");
        let reply = adapter
            .chat(
                &ChatParams::new("gpt-4o-THIS-MUST-NOT-TRAVEL"),
                &[Message::user("hello")],
            )
            .await
            .expect("the mock replies");

        let request = server.first_request();
        assert!(
            !request.path.contains("THIS-MUST-NOT-TRAVEL"),
            "the requested model reached the URL: {}",
            request.path
        );
        assert!(
            !request.body.contains("THIS-MUST-NOT-TRAVEL"),
            "the requested model reached the body: {}",
            request.body
        );
        assert!(
            request.path.contains("prod-deployment"),
            "the deployment is what routes: {}",
            request.path
        );
        // The endpoint reported no model, so attribution falls back to the deployment,
        // never to the model the caller asked for.
        assert_eq!(reply.model, "prod-deployment");
    }

    #[test]
    fn urls_route_through_the_deployment_with_the_api_version() {
        let provider = AzureOpenAi::new("https://res.openai.azure.com/", "gpt-4o-prod", "k")
            .with_api_version("2024-10-21");
        assert_eq!(
            provider.chat_url(),
            "https://res.openai.azure.com/openai/deployments/gpt-4o-prod/chat/completions?api-version=2024-10-21"
        );
    }

    #[tokio::test]
    async fn the_bound_deployment_is_the_model_listing() {
        let provider = AzureOpenAi::new("https://res.openai.azure.com", "gpt-4o-prod", "k");
        assert_eq!(
            provider.list_models().await.unwrap(),
            vec!["gpt-4o-prod".to_string()]
        );
    }

    #[tokio::test]
    async fn a_request_routes_through_the_deployment_url_and_carries_no_model_field() {
        let server =
            MockServer::with(MockResponse::json(completion_reply("gpt-4o-2024-08-06"))).await;
        let provider = AzureOpenAi::new(server.base_url(), DEPLOYMENT, TEST_KEY);
        let reply = provider
            .chat(
                &ChatParams::new("gpt-4o-mini-requested"),
                &[Message::system("contract"), Message::user("grounding")],
            )
            .await
            .unwrap();

        let request = server.first_request();
        assert_eq!(request.method, "POST");
        // The deployment name and the api-version live in the URL. Route it like plain
        // OpenAI (`/v1/chat/completions`) and Azure answers 404, not a useful error.
        assert_eq!(
            request.path,
            format!(
                "/openai/deployments/{DEPLOYMENT}/chat/completions?api-version={DEFAULT_API_VERSION}"
            )
        );
        // Azure authenticates with `api-key`; a bearer token is rejected outright, so the
        // absence of `authorization` is as load-bearing as the presence of `api-key`.
        assert_eq!(request.header("api-key"), Some(TEST_KEY));
        assert!(request.header("authorization").is_none());

        let body = request.json();
        // THE Azure property: the deployment in the URL selects the model, so a `model`
        // field in the body is at best ignored and at worst a 400. `ChatParams::model` is
        // deliberately not forwarded even though it was set to something different.
        assert!(
            body.get("model").is_none(),
            "the body must not select a model: {body}"
        );
        // Unlike Anthropic, the system turn stays in `messages`. This is the OpenAI wire.
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
        assert_eq!(body["messages"][0]["role"], json!("system"));
        assert_eq!(body["messages"][0]["content"], json!("contract"));
        assert_eq!(body["messages"][1]["role"], json!("user"));
        // No cap requested, so none is imposed, the deployment's own default applies.
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("tools").is_none());

        assert_eq!(provider.id(), PROVIDER_ID);
        assert_eq!(reply.provider, PROVIDER_ID);
        // What Azure reported serving, not the deployment guess and not the request.
        assert_eq!(reply.model, "gpt-4o-2024-08-06");
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (41, 9));
        assert!(reply.content.contains("conclude"));
    }

    #[tokio::test]
    async fn a_reply_that_names_no_model_attributes_to_the_deployment_never_to_the_request() {
        // `ChatParams::model` never reached the wire on this transport, so recording it as
        // what served the reply would be a fabricated fact. The deployment is the only
        // thing the adapter actually knows.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
        ))
        .await;
        let reply = AzureOpenAi::new(server.base_url(), DEPLOYMENT, TEST_KEY)
            .chat(
                &ChatParams::new("gpt-4o-mini-requested"),
                &[Message::user("hi")],
            )
            .await
            .unwrap();
        assert_eq!(reply.model, DEPLOYMENT);
        assert_ne!(reply.model, "gpt-4o-mini-requested");
        assert_eq!(reply.provider, PROVIDER_ID);
    }

    #[tokio::test]
    async fn a_vendor_refusal_reaches_this_transport_as_a_refusal_not_as_empty_content() {
        // Azure parses replies with `openai::parse_chat_response`, so it inherits the
        // vendor-refusal error rather than reimplementing it. Three adapters had a test
        // naming that refusal and this one did not: inheritance is a structure that holds
        // today, not a property anything asks about. An Azure-specific parse, the API has
        // diverged from OpenAI's before, would take the refusal with it and every existing
        // test would still pass.
        //
        // The distinction being pinned is a refusal versus a successful empty string. The
        // second is the dangerous one: it reaches a caller as a reply the model never gave.
        let server = MockServer::with(MockResponse::json(
            r#"{"choices":[{"message":{"content":""},"finish_reason":"content_filter"}],"usage":{"prompt_tokens":9,"completion_tokens":0}}"#,
        ))
        .await;
        let outcome = AzureOpenAi::new(server.base_url(), DEPLOYMENT, TEST_KEY)
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await;
        assert!(
            matches!(&outcome, Err(ProviderError::NoContent { reason }) if reason == "finish_reason=content_filter"),
            "a content-filtered Azure reply must name why it is empty: {outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_filtered_stream_reaches_this_transport_with_its_reason_intact() {
        // Asked separately from OpenAI's for the reason the plain-path test existed: this
        // adapter shares that SSE parser today, and "shares it today" is not a property.
        let server = MockServer::with(MockResponse::sse(
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}

data: [DONE]

",
        ))
        .await;
        let mut sink = |_: &str| {};
        let outcome = AzureOpenAi::new(server.base_url(), DEPLOYMENT, TEST_KEY)
            .chat_streamed(&ChatParams::new("m"), &[Message::user("hi")], &mut sink)
            .await;
        assert!(
            matches!(&outcome, Err(ProviderError::NoContent { reason }) if reason == "finish_reason=content_filter"),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn an_explicit_max_tokens_rides_both_the_plain_and_the_streamed_body() {
        let server = MockServer::start(vec![
            MockResponse::json(completion_reply("m")),
            MockResponse::sse(
                "data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\ndata: [DONE]\n\n",
            ),
        ])
        .await;
        let provider = AzureOpenAi::new(server.base_url(), DEPLOYMENT, TEST_KEY);
        let params = ChatParams::new("ignored-on-this-wire").with_max_tokens(256);

        provider
            .chat(&params, &[Message::user("hi")])
            .await
            .unwrap();
        let mut sink = |_: &str| {};
        provider
            .chat_streamed(&params, &[Message::user("hi")], &mut sink)
            .await
            .unwrap();

        // A completion cap is a cost control. Honouring it on `chat` but dropping it on
        // `chat_streamed` is the kind of asymmetry that only shows up on a bill.
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].json()["max_tokens"], json!(256));
        assert_eq!(requests[1].json()["max_tokens"], json!(256));
        // Neither path smuggles the requested model into the body.
        assert!(requests[0].json().get("model").is_none());
        assert!(requests[1].json().get("model").is_none());
    }

    #[tokio::test]
    async fn a_streamed_reply_asks_for_the_usage_chunk_and_fires_deltas_in_order() {
        let stream = concat!(
            r#"data: {"choices":[{"delta":{"role":"assistant","content":""}}]}"#,
            "\n\n",
            r#"data: {"choices":[{"delta":{"content":"Hel"}}]}"#,
            "\n\n",
            r#"data: {"choices":[{"delta":{"content":"lo"}}]}"#,
            "\n\n",
            r#"data: {"choices":[],"usage":{"prompt_tokens":18,"completion_tokens":5}}"#,
            "\n\ndata: [DONE]\n\n",
        );
        let server = MockServer::with(MockResponse::sse(stream)).await;
        let provider = AzureOpenAi::new(server.base_url(), DEPLOYMENT, TEST_KEY);

        let mut deltas: Vec<String> = Vec::new();
        let reply = {
            let mut on_delta = |delta: &str| deltas.push(delta.to_string());
            provider
                .chat_streamed(
                    &ChatParams::new("ignored-on-this-wire"),
                    &[Message::user("hi")],
                    &mut on_delta,
                )
                .await
                .unwrap()
        };

        // The empty opening delta is not a chunk to render; the two text ones are, in order.
        assert_eq!(deltas, vec!["Hel".to_string(), "lo".to_string()]);
        assert_eq!(reply.content, "Hello");
        // Azure omits the final usage chunk unless it is asked for, and a run with zeroed
        // token counts silently defeats every budget the session enforces.
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (18, 5));
        assert_eq!(reply.model, DEPLOYMENT);
        assert_eq!(reply.provider, PROVIDER_ID);

        let request = server.first_request();
        assert_eq!(request.header("api-key"), Some(TEST_KEY));
        assert!(
            request
                .path
                .contains(&format!("/deployments/{DEPLOYMENT}/"))
        );
        let body = request.json();
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["stream_options"]["include_usage"], json!(true));
        assert!(body.get("model").is_none());
    }

    #[tokio::test]
    async fn native_tool_calls_normalize_to_one_action_on_both_the_plain_and_streamed_paths() {
        let tool_reply = json!({
            "model": "gpt-4o-2024-08-06",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "lookup", "arguments": "{\"q\":\"dcsync\"}" }
                    }]
                }
            }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 6 },
        })
        .to_string();
        let server = MockServer::start(vec![
            MockResponse::json(tool_reply.clone()),
            MockResponse::json(tool_reply),
        ])
        .await;
        let spec = json!({
            "type": "function",
            "function": {
                "name": "lookup",
                "description": "look it up",
                "parameters": { "type": "object", "properties": { "q": { "type": "string" } } }
            }
        });
        let provider = AzureOpenAi::new(server.base_url(), DEPLOYMENT, TEST_KEY)
            .with_native_tools(vec![spec.clone()]);

        let expected = json!({ "action": "tool", "tool": "lookup", "input": { "q": "dcsync" } });
        let reply = provider
            .chat(&ChatParams::new("ignored"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&reply.content).unwrap(),
            expected
        );
        assert_eq!((reply.prompt_tokens, reply.completion_tokens), (12, 6));
        assert_eq!(reply.model, "gpt-4o-2024-08-06");

        // Native tool deltas arrive fragmentary and are useless to render, so the streamed
        // path deliberately degrades to one callback with the finished action rather than
        // emitting half-formed JSON to a UI.
        let mut deltas: Vec<String> = Vec::new();
        let streamed = {
            let mut on_delta = |delta: &str| deltas.push(delta.to_string());
            provider
                .chat_streamed(
                    &ChatParams::new("ignored"),
                    &[Message::user("hi")],
                    &mut on_delta,
                )
                .await
                .unwrap()
        };
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0], streamed.content);
        assert_eq!(
            serde_json::from_str::<Value>(&streamed.content).unwrap(),
            expected
        );

        let requests = server.requests();
        // Azure speaks the OpenAI wire, so the specs ride verbatim, no conversion, and no
        // second spec source for a consumer to keep in step.
        assert_eq!(requests[0].json()["tools"], json!([spec]));
        // The streamed call took the plain endpoint, so it must not have asked to stream.
        assert!(requests[1].json().get("stream").is_none());
        assert_eq!(requests[1].json()["tools"], json!([spec]));
    }

    #[tokio::test]
    async fn a_dead_endpoint_reports_transport_on_both_paths_without_the_key() {
        let provider = AzureOpenAi::new(dead_endpoint().await, DEPLOYMENT, TEST_KEY);
        let params = ChatParams::new("ignored");

        let error = provider
            .chat(&params, &[Message::user("hi")])
            .await
            .unwrap_err();
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        // A connect failure is worth retrying, and its text must not carry the credential
        // into the caller's log.
        assert!(error.is_retryable());
        assert!(!error.to_string().contains(TEST_KEY), "{error}");

        let mut deltas = 0usize;
        let error = {
            let mut on_delta = |_: &str| deltas += 1;
            provider
                .chat_streamed(&params, &[Message::user("hi")], &mut on_delta)
                .await
                .unwrap_err()
        };
        assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
        // A failed send must not look like an empty successful stream to the consumer.
        assert_eq!(deltas, 0);
        assert!(!error.to_string().contains(TEST_KEY), "{error}");
    }

    #[test]
    fn the_api_key_never_appears_in_the_adapters_debug_rendering() {
        // `AzureOpenAi` derives `Debug`, and adapters end up inside spans, panic messages
        // and `{:?}` logs. Holding the key as a `SecretString` is what keeps it out of all
        // of them: revert that field to a plain `String` and the first assertion below
        // fails immediately.
        let provider = AzureOpenAi::new("https://res.openai.azure.com", DEPLOYMENT, TEST_KEY)
            .with_api_version("2024-10-21")
            .with_native_tools(vec![json!({ "function": { "name": "lookup" } })]);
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
        // The endpoint and deployment are NOT secrets and must stay visible, a debug
        // rendering that hides everything is useless for diagnosis.
        assert!(rendered.contains(DEPLOYMENT), "{rendered}");
        // Containment is not confiscation: every builder rebuilds `Self`, and the key must
        // still be reachable at the one place it is legitimately used.
        assert_eq!(provider.api_key.expose(), TEST_KEY);
        assert_eq!(provider.api_version, "2024-10-21");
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
        let adapter = AzureOpenAi {
            endpoint: "http://127.0.0.1:1".into(),
            deployment: "d".into(),
            api_key: "k".into(),
            api_version: "2024-02-01".into(),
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
