# Providers

A `Provider` is one chat round trip. Adapters own transport details; the kernel never
sees any of it. **Secret resolution stays consumer-side**, adapters receive a ready key
or `None`, never a vault reference, so the framework carries zero platform coupling.

Two rules every adapter in this crate obeys, both covered below: **a key is never
printable**, and **a reply says what actually served it**.

## Public items (`provider` module)

| Item | What it is |
|---|---|
| `Provider` | The trait: `chat(params, messages)` (+ `id`, `list_models`, `chat_streamed`) |
| `Provider::id` | A short, stable adapter slug, recorded on every reply (`"unknown"` by default) |
| `ChatParams` | `model`, `temperature` (0.1 default, analytical work), `max_tokens` (**one completion**, not a session budget) |
| `ChatReply` | Content + prompt/completion token counts + `model`/`provider` attribution + `served_from_cache` |
| `ChatReply::new(..).with_usage(p, c).served_by(provider, model)` | How a reply is built, the fields are public but the builders keep attribution from being forgotten |
| `ProviderError` | `Transport` / `Status{status, body}` / `RateLimited{retry_after, body}` / `Malformed` (`#[non_exhaustive]`); bodies are **scrubbed and bounded** |
| `ProviderError::is_retryable` / `retry_after` | Whether retrying could plausibly succeed, and the server's advertised delay when it gave one |
| `provider::is_retryable_status` | The **classifier** behind `ProviderError::is_retryable`: 408, 409, 429, and every 5xx, "could this plausibly succeed later?" |
| `retry::RETRYABLE_STATUSES` / `retry::is_retryable_status` | The **spending** policy `RetryProvider` acts on: 408, 429, 500, 502, 503, 504, 529. Narrower on purpose, 501 and 505 answer identically forever, and a blind repeat cannot resolve a 409, so an attempt spent there is budget burned. Never broader than the classifier |
| `openai::OpenAiCompat` | The lingua-franca adapter (OpenAI, gateways, Ollama, vLLM, LM Studio, llama.cpp, proxies) |
| `Provider::chat_streamed` | Trait-level streaming: default fires the callback once with the whole reply, so EVERY provider is streamable; incremental transports override |
| `with_native_tools(specs: Vec<Value>)`, on `OpenAiCompat`, `AnthropicNative`, `GeminiNative`, **and** `AzureOpenAi` | Native function-calling mode; one spec shape across all four adapters (see [The protocol](protocol.md)) |
| `openai::conclude_function_spec` | The finish-function spec for native mode |
| `anthropic::AnthropicNative` | The Anthropic Messages API adapter |
| `gemini::GeminiNative` | The Google Gemini `generateContent` adapter |
| `azure::AzureOpenAi` | Azure OpenAI: deployment-URL routing + `api-key` header |
| `known` | The preset catalog: one function per known OpenAI-compatible endpoint |
| `fallback::FallbackProvider` | An ordered chain, walk to the first healthy provider; one that fails *as an endpoint* enters **cooldown** and is de-prioritized (`with_cooldown`) instead of re-paying its timeout every call. A refusal that is a property of the request, a content filter, a safety block, an input this crate declined to send, moves to the next member without cooling the one that refused: it is working perfectly, and cooling it would demote it for every unrelated call in the window |
| `retry::RetryProvider` | Generic retry over ANY provider: retryable statuses (408/429/5xx/529), `RateLimited`, and transport failures; honors a server `Retry-After`, otherwise capped exponential backoff **with jitter** |
| `rate_limit::RateLimitedProvider` | Minimum-interval spacing between call starts (polite to rate limits and local models) |
| `cache::CachedProvider` / `ResponseCache` / `InMemoryCache` | Response caching keyed on namespace + model + sampling params + full transcript, never bleeds across conversations |

## Attribution: what actually served the round

`ChatReply` carries the provider id and the model **the endpoint reported serving**,
not the model that was configured. Those differ more often than they look like they
should: a fallback chain moves to another vendor entirely, a gateway silently remaps a
deprecated id, a pool answers from whichever deployment was warm. A run record is the
oracle for "what ran"; a settings screen is not.

```rust,ignore
// Inside an adapter: state what served the reply, alongside the usage the endpoint gave.
Ok(ChatReply::new(content)
    .with_usage(prompt_tokens, completion_tokens)
    .served_by(self.id(), reported_model))
```

The attribution then flows through `ModelReply::from(&reply)` into the session, which
stamps it onto every `StepRecord`, emits a `Note` step the first time it *changes*
mid-run, and exposes the whole set through `session.attributions()` /
`RunOutcome::attributions()`. More than one entry means a fallback fired or a gateway
remapped the request, which is exactly the kind of fact an audit trail exists to surface.

`Provider::id()` is the adapter half of that pair: `openai_compat`, `anthropic`, `gemini`,
`azure_openai` for the shipped adapters. The trait default is `"unknown"`, so an external
implementation still compiles and an unattributed run is honestly *labelled* unattributed
rather than silently mislabelled. The decorators (`CachedProvider`, `RetryProvider`,
`RateLimitedProvider`) report the **inner** adapter that actually ran, never themselves, and
a `FallbackProvider` passes the winning link's reply through untouched, so a chain that
fails over to a different vendor shows up as a second attribution rather than as nothing.

## Credentials and error bodies

Adapters hold their key as a `SecretString`. It has no `Display` (so `format!("{key}")` is
a compile error) and its `Debug` is a fixed redaction marker, so `#[derive(Debug)]` on an
adapter, or on anything holding one, cannot leak the key into a log line, a tracing
field, or a panic message. `expose()` is the single, greppable place a key leaves
containment, and it belongs in the code that builds the auth header.

Captured response bodies are the other direction of the same problem: endpoints routinely
echo request material, including the credential that failed, into error payloads, and
consumers log those errors. `ProviderError::Status` and `RateLimited` therefore carry a
body that has been passed through `secret::scrub` and *then* bounded to 300 characters.
The order is the security property: bounding first would cut a credential that straddles
the cap into a fragment short enough to no longer look like a credential to the scrubber.
The excerpt is kept rather than dropped because an operator genuinely needs the upstream
reason (`model not found`, `context length exceeded`).

## Provider coverage

Breadth here is deliberate engineering, not adapter sprawl: most of the provider
landscape speaks the OpenAI chat-completions wire, so it is served by **one hardened,
tested transport** behind a catalog of presets, while wires that are genuinely different
get real native adapters.

| Provider | How | Entry point |
|---|---|---|
| OpenAI | preset | `known::openai(key)` |
| Anthropic (Claude) | **native wire** | `AnthropicNative::new(base, key)` |
| Google Gemini | **native wire** | `GeminiNative::new(key)` |
| Azure OpenAI | **native wire** | `AzureOpenAi::new(endpoint, deployment, key)` |
| Mistral AI | preset | `known::mistral(key)` |
| Groq | preset | `known::groq(key)` |
| DeepSeek | preset | `known::deepseek(key)` |
| Together AI | preset | `known::together(key)` |
| Fireworks AI | preset | `known::fireworks(key)` |
| xAI (Grok) | preset | `known::xai(key)` |
| Perplexity | preset | `known::perplexity(key)` |
| OpenRouter (many upstreams) | preset | `known::openrouter(key)` |
| Hugging Face (router) | preset | `known::huggingface(key)` |
| Cohere (compat surface) | preset | `known::cohere(key)` |
| Moonshot (Kimi) | preset | `known::moonshot(key)` |
| Alibaba Qwen (DashScope) | preset | `known::qwen(key)` |
| Ollama (local) | preset | `known::ollama()` |
| LM Studio (local) | preset | `known::lm_studio()` |
| vLLM (local) | preset | `known::vllm()` |
| llama.cpp / TGI / any compatible gateway | escape hatch | `OpenAiCompat::new(base, key)` |
| AWS Bedrock | via an OpenAI-compatible gateway | deliberate: native SigV4 signing would drag the AWS SDK into a security crate |
| Google Vertex | via `GeminiNative::with_base_url` behind an OAuth proxy | deliberate: OAuth token flows stay consumer-side |

Every preset returns a plain `OpenAiCompat`, keep configuring it (`with_timeout`,
`with_native_tools`) and wrap it (`RetryProvider`, `CachedProvider`, …). Vendors move
URLs occasionally; `OpenAiCompat::new` is always the escape hatch, and `base_url()`
tells you what an adapter is bound to.

## Which adapter does what (the honest matrix)

Capabilities are **not** uniform across adapters. The OpenAI-compatible transport is the most
complete; the wrappers fill the gaps for the native wires, so these are *defaults*, not
ceilings.

| Capability | `OpenAiCompat` / presets | `AnthropicNative` / `GeminiNative` / `AzureOpenAi` |
|---|---|---|
| Chat + usage accounting | ✅ | ✅ |
| Native function-calling (`with_native_tools`) | ✅ | ✅ |
| Incremental SSE token streaming | ✅ | ✅ (Anthropic, Gemini, Azure) |
| Built-in transport retries | ✅ | ✗, wrap with `RetryProvider` |
| `Retry-After` surfaced on 429 (`ProviderError::RateLimited`) | ✅ | ✅ |

All four adapters classify non-2xx responses through the same shared error path, so a 429
surfaces `RateLimited { retry_after, .. }` identically everywhere, and **no adapter sleeps
on it by itself**: `RetryProvider` is the piece that actually waits (jittered backoff,
honoring a server `Retry-After`), and `FallbackProvider` adds cooldown-based failover.

The native function-calling row is backed by tests, not prose: each adapter's own test
module asserts the installed specs ride the request body (`tools` on the OpenAI-shaped
wires and Azure, Anthropic's `tools` with `input_schema`, Gemini's `functionDeclarations`)
and that structured tool-call replies normalize back into the kernel action shape, with a
negative control asserting the field is absent when no specs are installed, so this table
cannot silently drift from the code again.

## OpenAI-compatible (`OpenAiCompat`)

- `new(base_url, api_key)`, `None` key for keyless local endpoints (Ollama etc.).
- Transient transport failures retry with capped exponential backoff
  (`with_transport_retries`, default 2); HTTP error statuses do **not** retry here (put a
  `FallbackProvider` above it for that).
- `list_models` degrades to an empty list when the endpoint has no `/models`. That is
  a capability signal, not an error.
- `chat_streamed` (trait override) fires the callback per SSE token chunk and still
  returns the complete `ChatReply`, streaming is presentation; the loop always parses
  complete replies. In native-tools mode it degrades to one complete-reply callback
  (tool-call deltas are fragmentary).

## Anthropic-native (`AnthropicNative`)

The first non-OpenAI wire, proving the abstraction carries. The adapter absorbs:
header auth (`x-api-key` + `anthropic-version`), the system prompt as a top-level
parameter (the transcript is split automatically), the **required** `max_tokens`
(defaulted to 4096 when `ChatParams` leaves it unset), content-block replies (**all** text
blocks are concatenated), and `input/output_tokens` usage naming. It supports native
tool-calling (`with_native_tools`, the OpenAI-style specs are converted to Anthropic's
`input_schema` shape and `tool_use` replies normalized back to the kernel action shape); it
streams token deltas via `chat_streamed` (SSE). Wrap it in `RetryProvider` for backoff.

## Gemini-native (`GeminiNative`)

The Google Generative Language API wire. The adapter absorbs: auth via the
`x-goog-api-key` header, system prompts as a top-level `systemInstruction` part, the
`user`/`model` role vocabulary (assistant turns are renamed on the wire), sampling under
`generationConfig`, multi-part candidate replies (parts concatenate), and
`usageMetadata` token naming. `list_models` serves the real `/v1beta/models` listing
with the `models/` prefix stripped. A blocked or empty candidate is `Malformed`, never
a silent empty reply. Native tool-calling is supported (`with_native_tools`, emitted as
`functionDeclarations`, `functionCall` replies normalized back to the kernel action shape).
It streams token deltas via `chat_streamed` (`streamGenerateContent?alt=sse`). Keep the
transport minimal and wrap with `RetryProvider` for backoff.

## Azure OpenAI (`AzureOpenAi`)

The OpenAI response shape behind Azure's routing: the URL is
`{endpoint}/openai/deployments/{deployment}/chat/completions?api-version=…`
(`with_api_version` overrides the default), auth is the `api-key` header, and the model
is selected by the **deployment in the URL**, `ChatParams::model` is ignored on the
wire but still keys caches and records. `list_models` answers with the bound deployment. It
supports native tool-calling (`with_native_tools`) and streams token deltas via
`chat_streamed` (the OpenAI SSE wire is shared verbatim).

## Fallback chains (`FallbackProvider`)

```rust,ignore
let provider = FallbackProvider::new(vec![
    Arc::new(OpenAiCompat::new("https://api.openai.com/v1", Some(key))),
    Arc::new(OpenAiCompat::new("http://127.0.0.1:11434/v1", None)),   // local fallback
]);
```

Every provider sees the identical request; the session neither knows nor cares which
answered. All error kinds fall through (a `Malformed` body from one endpoint may well
succeed on the next); a fully-failed chain reports the *last* error. `last_served()`
exposes which link answered most recently, telemetry, not control flow.

## Composing wrappers

The wrappers are ordinary providers, so they stack, order matters and reads outside-in:

```rust,ignore
// cache hits skip everything -> fall back across endpoints -> retry transients per endpoint
let provider = CachedProvider::new(
    FallbackProvider::new(vec![
        Arc::new(RetryProvider::new(primary)),
        Arc::new(RetryProvider::new(local_fallback)),
    ]),
    Arc::new(InMemoryCache::new(256)),
);
```

Put `CachedProvider` outermost when cache hits should skip the whole resilience stack;
put `RateLimitedProvider` innermost (per endpoint) when endpoints have different limits.

## Caching (`CachedProvider`)

The key covers the namespace, the model, the sampling parameters, and the full serialized
transcript, so a cache can never bleed answers between different conversations. When one
cache instance is shared across realms, add `with_namespace(realm_id)`: the transcript is
already part of the key, so a cross-realm hit needs two byte-identical transcripts, which
a templated system prompt with no realm-specific grounding produces exactly. The namespace
is a literal key prefix as well as a hash input, so a hash collision cannot become a
cross-realm read.

A hit is marked (`ChatReply::served_from_cache`), and that flag is load-bearing rather than
informational. The token counts on a hit are the *original* call's, and the session
enforces hard token and cost ceilings, charging them again would let a fully-cached run
exhaust a budget it never consumed, inverting the whole purpose of the cache. Cached tokens
are reported in [`Usage::cached_tokens`](records-and-eval.md) and excluded from the gated
totals. Be deliberate about caching at `temperature > 0`: you are trading response
diversity for cost, which is usually right for evals and usually wrong for creative use.

## Your own HTTP client (`with_http_client`)

Every adapter builds a `reqwest::Client` internally with a 120 s timeout. Pass your own to
reach anything that client cannot express, a private CA bundle, a corporate egress proxy,
client certificates for mTLS, connection-pool tuning, tracing middleware:

```rust,ignore
let http = reqwest::Client::builder()
    .add_root_certificate(corporate_ca)
    .proxy(reqwest::Proxy::all("http://egress.internal:3128")?)
    .timeout(Duration::from_secs(90))
    .build()?;

let provider = OpenAiCompat::new(base_url, key).with_http_client(http);
```

Available on `OpenAiCompat`, `AnthropicNative`, `AzureOpenAi`, `GeminiNative`,
`OpenAiCompatEmbeddings` and MCP's `HttpTransport`. The client is used verbatim, **including
its timeout**, which replaces the adapter's default, so build the timeout into the client
you pass. On the two adapters that also expose `with_timeout`, that method builds a *fresh*
client, so calling it afterwards discards yours.

## Images and documents (`Attachment`)

Attachments ride beside a message's text and render natively on every wire: content parts
with a `data:` URL on the OpenAI-compatible and Azure wires, `image` blocks on Anthropic,
`inlineData` on Gemini.

```rust,ignore
let message = Message::user("what does this screenshot show?")
    .with_attachment(Attachment::base64("image/png", base64_bytes));
```

**Read [the security model](security-model.md) before using this.** An attachment passes
through *none* of the crate's content defenses, fencing wraps untrusted text and the marker
scanner reads untrusted text, and neither can work on pixels. An instruction painted into a
screenshot reaches the model having bypassed both.

What is enforced, all before any network call: an attachment on a `Role::System` message is
refused (the trusted tier must not carry material the crate cannot inspect), one over
`MAX_ATTACHMENT_BYTES` is refused with a reason that names the cap and never echoes the
bytes, a malformed media type is refused, and on Gemini, which has no URL-image part, a
URL attachment is refused rather than dropped, because a dropped image leaves the model
answering confidently about something it never saw.

`AttachmentSource::Url` delegates the *fetch* to the provider's network, so it bypasses
whatever egress control you put in front of this crate, including the client above. Prefer
`Attachment::base64` for anything you did not author.

## Reaching a knob this crate never named (`with_provider_params`)

Providers ship parameters faster than any abstraction names them. `ChatParams` covers the
four that are universal, model, temperature, completion cap, cache breakpoints, and
`with_provider_params` covers everything else by merging your JSON into the request body:

```rust,ignore
use polarstrike_agentic::provider::ChatParams;
use serde_json::json;

// A reasoning model: no temperature, and a vendor field this crate does not name.
let params = ChatParams::new("claude-opus-5")
    .without_temperature()
    .with_provider_params(json!({ "thinking": { "type": "adaptive" } }));

// The OpenAI wire's reasoning knobs, including the token cap under its other name.
let params = ChatParams::new("a-reasoning-model")
    .without_temperature()
    .with_provider_params(json!({ "reasoning_effort": "high", "max_completion_tokens": 8_192 }));
```

`temperature` is `Option<f64>` because "omit this field" is a real requirement:
`without_temperature()` sends no key at all, rather than a value the endpoint may reject.
`ChatParams` is `#[non_exhaustive]` for the same reason, build it with `new` and the
`with_*` chain.

The merge runs **last**, so your fields win over what the adapter set, and it recurses into
objects, so a nested config block is extended rather than replaced (`generationConfig` on
the Gemini wire keeps the temperature and token cap the adapter built). Nothing is
validated: a key that collides with one the adapter sets will override it, including
`model` and `messages`, so a wrong key fails at the endpoint, not at compile time. And
never route model output into these fields; they are trusted and unscrubbed, and a model
that can write them controls your request.

The response cache keys on them, so two calls differing only in a vendor knob will not
collide.

## Prompt caching (`PromptCache`), the other cache

`CachedProvider` above caches whole **replies** on your side. Prompt caching is the
provider's own cache of your request's **prefix**, and the two bill in opposite directions.
Keeping them straight is the whole of this section.

An agentic loop is the shape prompt caching exists for. Every round resends the same system
prompt, the same tool catalogue, and a transcript that only grows at the end, so round *n*
pays to re-read rounds *1..n-1*. Set a breakpoint and the provider serves that prefix from
its cache instead:

```rust,ignore
use polarstrike_agentic::provider::{ChatParams, PromptCache};

// The system prompt is the prefix that is stable for the entire run.
let params = ChatParams::new("claude-opus-5").with_prompt_cache(PromptCache::System);

// Higher yield for a long tool-using run: the transcript gets a breakpoint too, so it
// advances with the conversation and each round re-reads every round before it.
let params = params.with_prompt_cache(PromptCache::SystemAndTranscript);
```

Nothing about what the model is *sent* changes, only what the provider may reuse, so a
cached round and an uncached one produce the same prompt. `AnthropicNative` emits the
`cache_control` breakpoints; `OpenAiCompat` caches automatically, so the setting is a no-op
there and hits are still reported.

**Streaming note.** `RunnerEvent::TokenDelta` carries the raw transport chunk, under a
JSON protocol that is the protocol envelope, so a UI fed those renders `{"`, `action`, `":"`
before a word of the answer. Render `RunnerEvent::AnswerDelta` instead: the runner decodes
the prose out of the partial reply and emits only what is new. See
[sessions](sessions.md).

**Cache traffic is spend, and it is gated.** A `served_from_cache` reply means no call was
made, so its tokens are reported and never charged. A prompt-cache *read* means the call was
made and was charged, at a discount, but charged. A run re-reading a 20k prefix every round
is spending on every round, so `Usage::cache_read_tokens` and `cache_write_tokens` count
toward `max_total_tokens` and `max_cost_micros`. Exempting them would disable the ceiling on
precisely the runs that consume the most.

The two wires report cache traffic in incompatible places and the adapters reconcile it:
Anthropic reports cached tokens *outside* `input_tokens`, while the OpenAI wire nests
`cached_tokens` *inside* `prompt_tokens`. Both end up in the same two fields, with
`prompt_tokens` meaning "billed at the full rate" on every wire.

Declare what the discount actually is, or you will be billed the full rate for it:

```rust,ignore
use polarstrike_agentic::bounds::Pricing;

// A read costs a tenth of a prompt token, a 5-minute write costs 1.25x one.
let pricing = Pricing::per_million(3_000_000, 15_000_000).with_anthropic_cache_rates();
```

An **undeclared** cache rate bills at the full prompt rate. That is deliberate: a discount
this crate guessed too low would let a run overspend a ceiling it was told to respect.
Verify the ratios against the rate card you are billed under, `with_anthropic_cache_rates`
is a convenience, not a claim about any model's list price.

Whether it pays is worth measuring rather than assuming, because a write costs *more* than a
plain prompt token and a short run can pay more than it saves. `Usage::cache_hit_percent` is
the figure to watch: it should climb toward 100 across a long run, and a number that stays
near zero means the prefix is not stable and the writes are buying nothing.

## Embeddings (`embedding` module)

The sibling transport for vectors: `Embedder` (`embed(texts) → one vector per text`),
`OpenAiCompatEmbeddings` (the `/embeddings` wire served by OpenAI, Mistral, Together,
Ollama, vLLM, LM Studio and most gateways, responses reorder by `index`, and a missing
vector for any input is `Malformed`, never a silent gap), and `cosine_similarity` (the
scoring primitive; mismatched dimensions and zero vectors score `0.0`, no signal, no
panic). Semantic memory built on top is covered in
[Memory and context](memory-and-context.md).

## Writing an adapter

Implement `Provider` (async-trait). Only `chat` is required; every other method has a
default, so the smallest adapter is one function. Contract expectations:

1. Return the assistant text verbatim, never trim, never "fix" the reply.
2. Report token usage when the wire provides it; zeros when it does not.
3. Override `id()` with a short, stable slug, and stamp attribution with
   `served_by(self.id(), reported_model)`, reporting the model the *endpoint* named,
   falling back to the requested id only when it names none. Leaving the default means
   the run is honestly labelled `unknown`, which is better than a guess.
4. Hold the credential as a `SecretString` and scrub any body you capture into an error.
5. Map failures honestly: unreachable → `Transport`, non-2xx → `Status` (429 →
   `RateLimited`, carrying `Retry-After` when the server sent one), unparseable body →
   `Malformed`.
6. Do not implement prompting logic. Adapters move bytes.
