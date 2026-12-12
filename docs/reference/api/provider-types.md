<!-- description: OpenAI-style servers, Anthropic, Gemini and Azure OpenAI. -->
<!-- tags: polarstrike-agentic, API -->

# Provider types

OpenAI-style servers, Anthropic, Gemini and Azure OpenAI.

| Module | What it contains |
| --- | --- |
| `polarstrike_agentic::provider::openai` | Models behind an API in the style of OpenAI. Ollama, vLLM, LM Studio and many hosted services use it too. For known services, the functions in `known` fill in the address. |
| `polarstrike_agentic::provider::anthropic` | Models of Anthropic, through its own API. |
| `polarstrike_agentic::provider::gemini` | Gemini models of Google, through their own API. |
| `polarstrike_agentic::provider::azure` | Models in Azure OpenAI. The deployment in the address decides which model answers. The name in [`ChatParams`](providers.md#chatparams) is not sent, but it appears in the record and in the key of a cache. |

| Name | What it is for |
| --- | --- |
| [`OpenAiCompat`](#openaicompat) | A server that understands `/chat/completions` in the style of OpenAI |
| [`conclude_function_spec`](#conclude_function_spec) | Returns the function with which a model concludes in function calling |
| [`conclude_function_spec_with_schema`](#conclude_function_spec_with_schema) | Does the same with a JSON Schema of the result |
| [`AnthropicNative`](#anthropicnative) | The Messages API of Anthropic |
| [`GeminiNative`](#gemininative) | The Gemini API of Google |
| [`AzureOpenAi`](#azureopenai) | A deployment in Azure OpenAI |

## OpenAiCompat

A server that understands `/chat/completions` in the style of OpenAI.

```rust,ignore
use polarstrike_agentic::provider::known;
use polarstrike_agentic::provider::openai::OpenAiCompat;

// Any server with an API in the style of OpenAI, here vLLM without a key.
let local = OpenAiCompat::new("http://localhost:8000/v1", None);

// For known services, the address is filled in for you.
let hosted = known::openai(std::env::var("OPENAI_API_KEY").unwrap_or_default());
```

### new

```rust,ignore
pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> OpenAiCompat
```

Creates one for an address such as `https://api.openai.com/v1`. Pass `None` if no key is needed.

### with_json_mode

```rust,ignore
pub fn with_json_mode(self) -> OpenAiCompat
```

Asks the server to allow only replies with an `action`.

Small local models then make fewer mistakes. The server has to support `json_schema`. Use it for runs, not for an [`Extractor`](extractor.md#extractor-1), whose replies have no action.

### with_native_tools

```rust,ignore
pub fn with_native_tools(self, specs: Vec<Value>) -> OpenAiCompat
```

Sends your tools for function calling. Get the list from [`native_toolset`](build-and-ask.md#native_toolset), and call [`AgenticBuilder::native_tools`](build-and-ask.md#native_tools) on the run.

### with_timeout

```rust,ignore
pub fn with_timeout(self, timeout: Duration) -> OpenAiCompat
```

Changes how long a call may take. The default is 120 seconds. A large local model can need more.

### with_http_client

```rust,ignore
pub fn with_http_client(self, http: reqwest::Client) -> OpenAiCompat
```

Uses your own HTTP client, for example with a proxy or a private certificate authority.

Its time limit replaces the one of this crate, so set one. Do not call [`with_timeout`](#with_timeout) afterwards, because that creates a new client.

### with_transport_retries

```rust,ignore
pub fn with_transport_retries(self, retries: u32) -> OpenAiCompat
```

Changes how often a request is sent again if it did not get through. The default is 2. For other errors, use a [`RetryProvider`](retry-fallback-and-cache.md#retryprovider).

### base_url

```rust,ignore
pub fn base_url(&self) -> &str
```

Returns the address without a slash at the end.

## conclude_function_spec

```rust,ignore
pub fn conclude_function_spec(contract: &str) -> Value
```

Returns the function with which a model concludes in function calling. `contract` describes the fields of the result.

[`native_toolset`](build-and-ask.md#native_toolset) adds it for you.

## conclude_function_spec_with_schema

```rust,ignore
pub fn conclude_function_spec_with_schema(contract: &str, schema: Option<Value>) -> Value
```

Does the same with a JSON Schema of the result. A provider that enforces the schema cannot return anything else.

## AnthropicNative

The Messages API of Anthropic. It needs a limit for the length of a reply, so the crate sends one if you did not set it.

```rust,ignore
use polarstrike_agentic::provider::anthropic::AnthropicNative;

// Only the host. The crate adds `/v1/messages` itself.
let key = std::env::var("ANTHROPIC_API_KEY").unwrap_or_default();
let provider = AnthropicNative::new("https://api.anthropic.com", key);
```

### new

```rust,ignore
pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> AnthropicNative
```

Creates one for `https://api.anthropic.com` or a gateway with the same API.

### with_native_tools

```rust,ignore
pub fn with_native_tools(self, specs: Vec<Value>) -> AnthropicNative
```

Sends your tools for function calling. Get the list from [`native_toolset`](build-and-ask.md#native_toolset), and call [`AgenticBuilder::native_tools`](build-and-ask.md#native_tools) on the run.

### with_version

```rust,ignore
pub fn with_version(self, version: impl Into<String>) -> AnthropicNative
```

Changes the version of the API in the header `anthropic-version`.

### with_timeout

```rust,ignore
pub fn with_timeout(self, timeout: Duration) -> AnthropicNative
```

Changes how long a call may take. The default is 120 seconds.

### with_http_client

```rust,ignore
pub fn with_http_client(self, http: reqwest::Client) -> AnthropicNative
```

Uses your own HTTP client, for example with a proxy or a private certificate authority.

Its time limit replaces the one of this crate, so set one. Do not call [`with_timeout`](#with_timeout-1) afterwards, because that creates a new client.

## GeminiNative

The Gemini API of Google. It does not repeat failed calls, so wrap it in a [`RetryProvider`](retry-fallback-and-cache.md#retryprovider).

```rust,ignore
use polarstrike_agentic::provider::gemini::GeminiNative;

let provider = GeminiNative::new(std::env::var("GEMINI_API_KEY").unwrap_or_default());
```

### new

```rust,ignore
pub fn new(api_key: impl Into<String>) -> GeminiNative
```

Creates one for the API of Google.

### with_base_url

```rust,ignore
pub fn with_base_url(base_url: impl Into<String>, api_key: impl Into<String>) -> GeminiNative
```

Creates one for a gateway with the same API.

### with_native_tools

```rust,ignore
pub fn with_native_tools(self, specs: Vec<Value>) -> GeminiNative
```

Sends your tools for function calling. Get the list from [`native_toolset`](build-and-ask.md#native_toolset), and call [`AgenticBuilder::native_tools`](build-and-ask.md#native_tools) on the run.

### with_http_client

```rust,ignore
pub fn with_http_client(self, http: reqwest::Client) -> GeminiNative
```

Uses your own HTTP client, for example with a proxy or a private certificate authority. Its time limit replaces the one of this crate, so set one.

## AzureOpenAi

A deployment in Azure OpenAI.

```rust,ignore
use polarstrike_agentic::provider::azure::AzureOpenAi;

// The deployment decides which model answers.
let provider = AzureOpenAi::new(
    "https://my-resource.openai.azure.com",
    "gpt-4o-prod",
    std::env::var("AZURE_OPENAI_KEY").unwrap_or_default(),
);
```

### new

```rust,ignore
pub fn new(
    endpoint: impl Into<String>,
    deployment: impl Into<String>,
    api_key: impl Into<String>,
) -> AzureOpenAi
```

Creates one for an address such as `https://my-resource.openai.azure.com` and the name of a deployment.

### with_api_version

```rust,ignore
pub fn with_api_version(self, version: impl Into<String>) -> AzureOpenAi
```

Changes the version of the API in the address.

### with_native_tools

```rust,ignore
pub fn with_native_tools(self, specs: Vec<Value>) -> AzureOpenAi
```

Sends your tools for function calling. Get the list from [`native_toolset`](build-and-ask.md#native_toolset), and call [`AgenticBuilder::native_tools`](build-and-ask.md#native_tools) on the run.

### with_http_client

```rust,ignore
pub fn with_http_client(self, http: reqwest::Client) -> AzureOpenAi
```

Uses your own HTTP client, for example with a proxy or a private certificate authority. Its time limit replaces the one of this crate, so set one.

## Constants

| Constant | Type | What it is |
| --- | --- | --- |
| `openai::PROVIDER_ID` | `&str` | The name in the record: `openai_compat`. |
| `anthropic::PROVIDER_ID` | `&str` | The name in the record: `anthropic`. |
| `gemini::PROVIDER_ID` | `&str` | The name in the record: `gemini`. |
| `azure::PROVIDER_ID` | `&str` | The name in the record: `azure_openai`. |

## Next steps

* [Connect a model](../../models/providers.md)
* [Use Anthropic, Gemini or Azure](../../models/native-providers.md)
