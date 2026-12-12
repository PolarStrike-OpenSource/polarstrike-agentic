<!-- description: What every provider does, what it receives and what it returns. -->
<!-- tags: polarstrike-agentic, API -->

# Providers

`polarstrike_agentic::provider`

Models, and what is sent to them and comes back.

A [`Provider`](#provider) makes one call to a model. This module has providers for APIs in the style of OpenAI, for Anthropic, Gemini and Azure OpenAI, and wrappers that add retries, a fallback, a pause between calls and a cache. Wrappers are providers too, so you can combine them.

Keys are kept in a [`SecretString`](secrets.md#secretstring) and are never printed. A [`ChatReply`](#chatreply) names the model that really answered, which is not always the one you asked for.

| Name | What it is for |
| --- | --- |
| [`Provider`](#provider) | Makes calls to a model |
| [`ChatParams`](#chatparams) | Which model to call, and how |
| [`ChatReply`](#chatreply) | What a model answered, what it used, and who answered |
| [`PromptCache`](#promptcache) | Which part of the conversation the provider may keep in its cache |
| [`is_retryable_status`](#is_retryable_status) | Returns `true` for a status that could go away: 408, 409, 429 and everything from 500 |
| [`ProviderError`](#providererror) | Why a model did not answer |

## Provider

Makes calls to a model. Implement it to connect one that this crate does not know.

### id

```rust,ignore
fn id(&self) -> &str
```

Returns a short name for the record, such as `anthropic`. The default is `unknown`.

It has a default, so you can leave it out.

### chat

```rust,ignore
async fn chat(
    &self,
    params: &ChatParams,
    messages: &[Message],
) -> Result<ChatReply, ProviderError>
```

Sends the conversation and returns the reply.

**Errors.** Returns a [`ProviderError`](#providererror) if there is no usable reply.

You have to write it yourself.

### list_models

```rust,ignore
async fn list_models(&self) -> Result<Vec<String>, ProviderError>
```

Returns the names of the models. The default is an empty list, because many servers do not offer one.

**Errors.** Returns a [`ProviderError`](#providererror) if the list exists and could not be read.

It has a default, so you can leave it out.

### chat_streamed

```rust,ignore
async fn chat_streamed(
    &self,
    params: &ChatParams,
    messages: &[Message],
    on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
) -> Result<ChatReply, ProviderError>
```

Does the same as [`chat`](#chat) and passes each piece of the reply to `on_delta` while it arrives.

The default calls [`chat`](#chat) and passes the whole reply at once.

**Errors.** Returns the same errors as [`chat`](#chat).

It has a default, so you can leave it out.

### native_tool_names

```rust,ignore
fn native_tool_names(&self) -> Vec<String>
```

Returns the names of the tools that this provider sends for function calling. The default is an empty list.

[`AgenticBuilder`](build-and-ask.md#agenticbuilder) compares it with its own tools and refuses a run in which the two do not match.

It has a default, so you can leave it out.

## ChatParams

Which model to call, and how.

| Field | Type | What it holds |
| --- | --- | --- |
| `model` | `String` | The name of the model. |
| `temperature` | `Option<f64>` | How much the model varies its replies. With `None`, nothing is sent, and the provider decides. |
| `max_tokens` | `Option<u64>` | How long one reply may be, in tokens. To limit the whole run, use [`Bounds::max_total_tokens`](limits-and-prices.md#bounds). |
| `prompt_cache` | `PromptCache` | Which part of the conversation the provider may keep in its cache. |
| `provider_params` | `Option<Value>` | Further fields for the request, exactly as the provider expects them. |

### new

```rust,ignore
pub fn new(model: impl Into<String>) -> ChatParams
```

Creates the parameters for a model with a low temperature, which suits analysis better than creative writing.

### without_temperature

```rust,ignore
pub fn without_temperature(self) -> ChatParams
```

Sends no temperature. Many reasoning models refuse a request that has one.

```rust,ignore
use polarstrike_agentic::provider::ChatParams;

let params = ChatParams::new("a-reasoning-model").without_temperature();
assert_eq!(params.temperature, None);
```

### with_provider_params

```rust,ignore
pub fn with_provider_params(self, params: Value) -> ChatParams
```

Adds fields to the request that this crate does not know, such as the effort of a reasoning model.

They are added last and win over what the crate wrote. An object inside is extended, not replaced. Never put text from a model in here.

```rust,ignore
use polarstrike_agentic::provider::ChatParams;
use serde_json::json;

let params = ChatParams::new("claude-opus-5")
    .without_temperature()
    .with_provider_params(json!({ "thinking": { "type": "adaptive" } }));
assert!(params.provider_params.is_some());
```

### with_prompt_cache

```rust,ignore
pub fn with_prompt_cache(self, prompt_cache: PromptCache) -> ChatParams
```

Sets which part of the conversation the provider may keep in its cache.

```rust,ignore
use polarstrike_agentic::provider::{ChatParams, PromptCache};

let params = ChatParams::new("claude-opus-5").with_prompt_cache(PromptCache::System);
assert!(params.prompt_cache.is_on());
```

### with_temperature

```rust,ignore
pub fn with_temperature(self, temperature: f64) -> ChatParams
```

Sets how much the model varies its replies.

### with_max_tokens

```rust,ignore
pub fn with_max_tokens(self, max_tokens: u64) -> ChatParams
```

Limits how long each reply may be, in tokens.

## ChatReply

What a model answered, what it used, and who answered.

A provider of your own creates it with [`new`](#new-1) and the functions that follow.

| Field | Type | What it holds |
| --- | --- | --- |
| `content` | `String` | The text of the reply. |
| `prompt_tokens` | `u64` | The tokens sent, or 0 if the provider did not say. |
| `completion_tokens` | `u64` | The tokens received, or 0 if the provider did not say. |
| `model` | `String` | The model that answered, as the provider reported it. |
| `provider` | `String` | The provider that answered. A wrapper reports the one inside it. |
| `served_from_cache` | `bool` | Whether the reply came from your own [`ResponseCache`](retry-fallback-and-cache.md#responsecache). Its tokens do not count against the limits. |
| `cache_read_tokens` | `u64` | The sent tokens that the provider read from its cache. They are not part of [`prompt_tokens`](#chatreply), and they cost something. |
| `cache_write_tokens` | `u64` | The sent tokens that the provider stored in its cache. They often cost more than normal ones. |

### new

```rust,ignore
pub fn new(content: impl Into<String>) -> ChatReply
```

Creates a reply with a text.

### from_cache

```rust,ignore
pub fn from_cache(self) -> ChatReply
```

Marks the reply as one from your own cache.

### with_usage

```rust,ignore
pub fn with_usage(self, prompt_tokens: u64, completion_tokens: u64) -> ChatReply
```

Adds the tokens: sent, then received. Do this in a provider of your own, because the limits on tokens and cost depend on it.

### with_cache_tokens

```rust,ignore
pub fn with_cache_tokens(self, read_tokens: u64, write_tokens: u64) -> ChatReply
```

Adds the tokens that the provider read from its cache and wrote to it. Do not include them in [`with_usage`](#with_usage).

### served_by

```rust,ignore
pub fn served_by(self, provider: impl Into<String>, model: impl Into<String>) -> ChatReply
```

Adds who answered: the provider, then the model.

### attribution

```rust,ignore
pub fn attribution(&self) -> Attribution
```

Returns who answered, for the record.

## PromptCache

Which part of the conversation the provider may keep in its cache.

A run sends the same instructions with every call. If the provider keeps them, it charges less for them. The model sees the same text either way. Providers without this feature ignore the setting, and some have a cache that works without it.

| Case | What it means |
| --- | --- |
| `Off` | Asks for nothing. This is the default. |
| `System` | Keeps the system prompt. This is the right choice for most runs. |
| `SystemAndTranscript` | Keeps the system prompt and the conversation so far. It helps long runs with many tools. Writing to the cache costs more than normal tokens, so a short run can become more expensive. Check [`Usage::cache_hit_percent`](records-and-usage.md#cache_hit_percent). |

### is_on

```rust,ignore
pub const fn is_on(self) -> bool
```

Returns `true` if anything may be kept.

### marks_transcript

```rust,ignore
pub const fn marks_transcript(self) -> bool
```

Returns `true` if the conversation may be kept too, not only the system prompt.

## is_retryable_status

```rust,ignore
pub fn is_retryable_status(status: u16) -> bool
```

Returns `true` for a status that could go away: 408, 409, 429 and everything from 500.

[`RetryProvider`](retry-fallback-and-cache.md#retryprovider) uses the stricter [`retry::is_retryable_status`](retry-fallback-and-cache.md#is_retryable_status), because not each of them is worth another try.

## ProviderError

Why a model did not answer. Keys are removed from the texts, and long texts are cut after 300 characters.

| Case | What it means |
| --- | --- |
| `Transport(String)` | The request did not get through, for example because there is no connection. |
| `Status { status, body }` | The provider answered with an error. |
| `RateLimited { retry_after, body }` | The provider received too many requests (HTTP 429). |
| `Malformed` | The answer does not have the expected form. Check the address. |
| `NoContent { reason }` | The provider answered, but without any text, and said why. Usually a content filter refused the request, or the limit for the length of the reply was too low. |
| `UnsupportedInput { reason }` | This crate refused the request before sending it, for example because an attachment is too large. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Status.status` | `u16` | The HTTP status. |
| `Status.body` | `String` | The beginning of the answer. |
| `RateLimited.retry_after` | `Option<std::time::Duration>` | How long to wait, if the provider said so. |
| `RateLimited.body` | `String` | The beginning of the answer. |
| `NoContent.reason` | `String` | The reason of the provider. |
| `UnsupportedInput.reason` | `String` | What has to change. |

### is_retryable

```rust,ignore
pub fn is_retryable(&self) -> bool
```

Returns `true` if the same request could work later. A wrong key or a wrong name of a model returns `false`.

### indicates_endpoint_fault

```rust,ignore
pub fn indicates_endpoint_fault(&self) -> bool
```

Returns `true` if the provider is the problem, and `false` if the request is.

[`FallbackProvider`](retry-fallback-and-cache.md#fallbackprovider) uses it. A provider that is down is avoided for a while. One that refused a single request is not.

### retry_after

```rust,ignore
pub fn retry_after(&self) -> Option<std::time::Duration>
```

Returns how long to wait, if the provider said so.

## Constants

| Constant | Type | What it is |
| --- | --- | --- |
| `MAX_ATTACHMENT_BYTES` | `usize` | How large one attachment may be, encoded: 5 MiB. A larger one is refused before anything is sent. |

## Next steps

* [Connect a model](../../models/providers.md)
* [Write your own provider](../../models/write-a-provider.md)
