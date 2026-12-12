<!-- description: What changes when you use Anthropic, Google Gemini or Azure OpenAI through their own formats. -->
<!-- tags: polarstrike-agentic, Providers -->

# Use Anthropic, Gemini or Azure

Most model hosts speak the OpenAI chat format. These three have their own way of doing things, so each has its own provider type. Your run does not change: the same tools, the same conclusion and the same limits work with all of them.

## Anthropic

```rust,ignore
use polarstrike_agentic::provider::anthropic::AnthropicNative;

let provider = AnthropicNative::new("https://api.anthropic.com", key);
let params = ChatParams::new("claude-sonnet-5-5").with_max_tokens(8_000);
```

| Good to know | |
| --- | --- |
| Length of a reply | This API requires a limit. Without `with_max_tokens`, the framework sends 4,096. Raise it for long answers. |
| Prompt caching | You choose what is cached. See [Save money with caching](caching.md). |
| API version | `with_version` changes the `anthropic-version` header |
| A gateway or proxy | Pass its address instead of the one above |

## Google Gemini

```rust,ignore
use polarstrike_agentic::provider::gemini::GeminiNative;

let provider = GeminiNative::new(key);
```

| Good to know | |
| --- | --- |
| A blocked answer | If a safety rule blocks the answer, you get the error `NoContent` with the reason. You never get an empty answer. |
| Images by address | This API cannot load an image from an address. [Send the image itself](images-and-documents.md). |
| Google Vertex | Use `GeminiNative::with_base_url` with a proxy that adds your access token |

## Azure OpenAI

On Azure you choose a model by its deployment, not by its name.

```rust,ignore
use polarstrike_agentic::provider::azure::AzureOpenAi;

let provider = AzureOpenAi::new("https://my-resource.openai.azure.com", "my-deployment", key);
let params = ChatParams::new("my-deployment");
```

| Good to know | |
| --- | --- |
| The model in `ChatParams` | It is not sent. It still names the model in your records, your prices and your cache, so write something you will recognize. |
| API version | The default is `2024-06-01`. Change it with `with_api_version`. |

## What all three share

* They send and count tokens, stream and support native function calling like every other provider.
* They do not retry by themselves. Wrap them in a [`RetryProvider`](resilience.md#retry-a-short-failure).
* They need a key. There is no mode without one.
* They accept [your own HTTP client](providers.md#bring-your-own-http-client).

**With retries**

```rust,ignore
use polarstrike_agentic::provider::anthropic::AnthropicNative;

let provider = RetryProvider::new(AnthropicNative::new("https://api.anthropic.com", key));
```

## Next steps

* [Save money with caching](caching.md)
* [Survive outages](resilience.md)
* [Provider types in the API reference](../reference/api/provider-types.md)
