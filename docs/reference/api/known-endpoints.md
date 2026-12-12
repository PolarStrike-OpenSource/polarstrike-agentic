<!-- description: Functions that fill in the address of a known service. -->
<!-- tags: polarstrike-agentic, API -->

# Known endpoints

`polarstrike_agentic::provider::known`

Functions that fill in the address of a known service.

Each one returns an [`OpenAiCompat`](provider-types.md#openaicompat) that you can configure further. If a service changes its address, or yours is not here, use [`OpenAiCompat::new`](provider-types.md#new).

| Name | What it is for |
| --- | --- |
| [`openai`](#openai) | OpenAI: `https://api.openai.com/v1` |
| [`mistral`](#mistral) | Mistral AI: `https://api.mistral.ai/v1` |
| [`groq`](#groq) | Groq: `https://api.groq.com/openai/v1` |
| [`deepseek`](#deepseek) | DeepSeek: `https://api.deepseek.com/v1` |
| [`together`](#together) | Together AI: `https://api.together.xyz/v1` |
| [`fireworks`](#fireworks) | Fireworks AI: `https://api.fireworks.ai/inference/v1` |
| [`xai`](#xai) | xAI: `https://api.x.ai/v1` |
| [`perplexity`](#perplexity) | Perplexity: `https://api.perplexity.ai` |
| [`openrouter`](#openrouter) | OpenRouter, many models with one key: `https://openrouter.ai/api/v1` |
| [`huggingface`](#huggingface) | Hugging Face: `https://router.huggingface.co/v1` |
| [`cohere`](#cohere) | Cohere: `https://api.cohere.ai/compatibility/v1` |
| [`moonshot`](#moonshot) | Moonshot AI: `https://api.moonshot.ai/v1` |
| [`qwen`](#qwen) | Qwen at Alibaba Cloud: `https://dashscope.aliyuncs.com/compatible-mode/v1` |
| [`ollama`](#ollama) | Ollama on this computer, without a key: `http://127.0.0.1:11434/v1` |
| [`lm_studio`](#lm_studio) | LM Studio on this computer, without a key: `http://127.0.0.1:1234/v1` |
| [`vllm`](#vllm) | vLLM on this computer, without a key: `http://127.0.0.1:8000/v1` |

## openai

```rust,ignore
pub fn openai(api_key: impl Into<String>) -> OpenAiCompat
```

OpenAI: `https://api.openai.com/v1`

## mistral

```rust,ignore
pub fn mistral(api_key: impl Into<String>) -> OpenAiCompat
```

Mistral AI: `https://api.mistral.ai/v1`

## groq

```rust,ignore
pub fn groq(api_key: impl Into<String>) -> OpenAiCompat
```

Groq: `https://api.groq.com/openai/v1`

## deepseek

```rust,ignore
pub fn deepseek(api_key: impl Into<String>) -> OpenAiCompat
```

DeepSeek: `https://api.deepseek.com/v1`

## together

```rust,ignore
pub fn together(api_key: impl Into<String>) -> OpenAiCompat
```

Together AI: `https://api.together.xyz/v1`

## fireworks

```rust,ignore
pub fn fireworks(api_key: impl Into<String>) -> OpenAiCompat
```

Fireworks AI: `https://api.fireworks.ai/inference/v1`

## xai

```rust,ignore
pub fn xai(api_key: impl Into<String>) -> OpenAiCompat
```

xAI: `https://api.x.ai/v1`

## perplexity

```rust,ignore
pub fn perplexity(api_key: impl Into<String>) -> OpenAiCompat
```

Perplexity: `https://api.perplexity.ai`

## openrouter

```rust,ignore
pub fn openrouter(api_key: impl Into<String>) -> OpenAiCompat
```

OpenRouter, many models with one key: `https://openrouter.ai/api/v1`

## huggingface

```rust,ignore
pub fn huggingface(api_key: impl Into<String>) -> OpenAiCompat
```

Hugging Face: `https://router.huggingface.co/v1`

## cohere

```rust,ignore
pub fn cohere(api_key: impl Into<String>) -> OpenAiCompat
```

Cohere: `https://api.cohere.ai/compatibility/v1`

## moonshot

```rust,ignore
pub fn moonshot(api_key: impl Into<String>) -> OpenAiCompat
```

Moonshot AI: `https://api.moonshot.ai/v1`

## qwen

```rust,ignore
pub fn qwen(api_key: impl Into<String>) -> OpenAiCompat
```

Qwen at Alibaba Cloud: `https://dashscope.aliyuncs.com/compatible-mode/v1`

## ollama

```rust,ignore
pub fn ollama() -> OpenAiCompat
```

Ollama on this computer, without a key: `http://127.0.0.1:11434/v1`

## lm_studio

```rust,ignore
pub fn lm_studio() -> OpenAiCompat
```

LM Studio on this computer, without a key: `http://127.0.0.1:1234/v1`

## vllm

```rust,ignore
pub fn vllm() -> OpenAiCompat
```

vLLM on this computer, without a key: `http://127.0.0.1:8000/v1`

## Next steps

* [Connect a model](../../models/providers.md)
