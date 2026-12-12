<!-- description: Choose a hosted or local model, set its options, and reach it through your own network. -->
<!-- tags: polarstrike-agentic, Providers -->

# Connect a model

A provider sends one conversation to a model and returns one reply. You create it with a key you already hold, and pass it to the run. Nothing is read from the environment behind your back.

## Choose a provider

| Model host | Create it with |
| --- | --- |
| OpenAI | `known::openai(key)` |
| Anthropic | `AnthropicNative::new("https://api.anthropic.com", key)` |
| Google Gemini | `GeminiNative::new(key)` |
| Azure OpenAI | `AzureOpenAi::new(endpoint, deployment, key)` |
| Mistral AI, Groq, DeepSeek | `known::mistral(key)`, `known::groq(key)`, `known::deepseek(key)` |
| Together AI, Fireworks AI | `known::together(key)`, `known::fireworks(key)` |
| xAI, Perplexity, Cohere | `known::xai(key)`, `known::perplexity(key)`, `known::cohere(key)` |
| Moonshot, Alibaba Qwen | `known::moonshot(key)`, `known::qwen(key)` |
| OpenRouter, Hugging Face | `known::openrouter(key)`, `known::huggingface(key)` |
| Ollama, LM Studio, vLLM on this machine | `known::ollama()`, `known::lm_studio()`, `known::vllm()` |
| Anything else that speaks the OpenAI chat format | `OpenAiCompat::new(base_url, Some(key))` |

Amazon Bedrock works through a gateway that offers the OpenAI format. Google Vertex works through `GeminiNative::with_base_url` behind a proxy that adds your token.

> [!NOTE]
> The OpenAI format has been tested end to end against live local models. The Anthropic and Gemini adapters are tested against a mock server and the published formats. If one of them behaves differently for you, please [open an issue](../help/contributing.md).

## See which models an endpoint offers

```rust,ignore
let provider = known::ollama();
for model in provider.list_models().await? {
    println!("{model}");
}
```

An endpoint that has no list returns an empty one.

## Set the options of a call

`ChatParams` holds the model name and the options every provider shares. The temperature starts at 0.1, which keeps answers steady from one run to the next.

```rust,ignore
let params = ChatParams::new("llama3.2")
    .with_temperature(0.0)
    .with_max_tokens(1_024);
```

`with_max_tokens` limits one reply. To limit the whole run, use [bounds](../concepts/budgets.md).

For an option that only one provider has, add it to the request body yourself. Some reasoning models also refuse a temperature, so you can leave it out:

```rust,ignore
let params = ChatParams::new("a-reasoning-model")
    .without_temperature()
    .with_provider_params(json!({ "reasoning_effort": "high" }));
```

Your fields are added last and win over what the framework set. Nested settings are merged, so you can add one field to a group without losing the rest. Nothing checks them for you: a wrong name fails at the provider. Never put text from a model or a customer in them.

## Use native function calling

By default the framework asks the model to reply in JSON, which works with every model. Models trained for function calling are often more reliable with their own format. Tell the provider which tools exist, and the run that its replies are native:

```rust,ignore
use polarstrike_agentic::agentic_runner::native_toolset;

let registry = ToolRegistry::new().register(order_status);
let provider = known::ollama().with_native_tools(native_toolset(&registry, &TextAnswer::new()));

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .registry(registry)
    .native_tools()
    .ask("Where is my order A-1001?")
    .await;
```

All four provider types support it, with the same two lines. If the provider was not given the same tools, the run ends as `Failed` before the first call and says what is missing. Otherwise the model would never learn that your tools exist.

## Know what each provider type does

| | `OpenAiCompat` and the `known` providers | `AnthropicNative`, `GeminiNative`, `AzureOpenAi` |
| --- | --- | --- |
| Token counts, native function calling, streaming | Yes | Yes |
| Reports how long to wait after a rate limit | Yes | Yes |
| Retries a short failure by itself | Twice, changed with `with_transport_retries` | No. Wrap it in a [`RetryProvider`](resilience.md#retry-a-short-failure). |

With native function calling, the answer arrives in one piece at the end instead of as it is written.

[Use Anthropic, Gemini or Azure](native-providers.md) has the details of the three in the last column.

## Bring your own HTTP client

Pass a client for a private certificate authority, an outgoing proxy, client certificates or a different timeout:

```rust,ignore
let http = reqwest::Client::builder()
    .proxy(reqwest::Proxy::all("http://proxy.example.com:3128")?)
    .timeout(Duration::from_secs(90))
    .build()?;

let provider = OpenAiCompat::new("https://models.example.com/v1", None).with_http_client(http);
```

Add `reqwest` 0.12 to your project for this. Your client is used exactly as you built it, including its timeout. The built-in one waits up to 120 seconds.

> [!NOTE]
> Set the timeout on the client you pass. Calling `with_timeout` afterwards builds a new client and drops yours.

## Next steps

* [Use Anthropic, Gemini or Azure](native-providers.md)
* [Survive outages](resilience.md)
* [Control spending](../running/spending.md)
