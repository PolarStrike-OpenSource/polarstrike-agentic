//! The known-endpoint catalog: one tested transport, the whole OpenAI-compatible
//! ecosystem.
//!
//! Most of the provider landscape, hosted and local, speaks the OpenAI
//! chat-completions wire, so provider breadth here is a catalog of **presets over the
//! one hardened adapter** ([`OpenAiCompat`]), not hundreds of bespoke integrations that
//! each need their own audit. Every preset returns a plain `OpenAiCompat` you can keep
//! configuring (`with_timeout`, `with_native_tools`, …) and wrap
//! ([`RetryProvider`](super::retry::RetryProvider),
//! [`CachedProvider`](super::cache::CachedProvider),
//! [`FallbackProvider`](super::fallback::FallbackProvider)).
//!
//! Vendors move URLs occasionally; every preset is a convenience over
//! [`OpenAiCompat::new`], which remains the escape hatch for any compatible endpoint
//! (vLLM on another host, llama.cpp `--api`, TGI, a corporate gateway, …).
//!
//! Native (non-OpenAI) wires live beside this catalog:
//! [`AnthropicNative`](super::anthropic::AnthropicNative),
//! [`GeminiNative`](super::gemini::GeminiNative),
//! [`AzureOpenAi`](super::azure::AzureOpenAi).

use super::openai::OpenAiCompat;

/// OpenAI: `https://api.openai.com/v1`.
pub fn openai(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.openai.com/v1", Some(api_key.into()))
}

/// Mistral AI: `https://api.mistral.ai/v1`.
pub fn mistral(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.mistral.ai/v1", Some(api_key.into()))
}

/// Groq: `https://api.groq.com/openai/v1`.
pub fn groq(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.groq.com/openai/v1", Some(api_key.into()))
}

/// DeepSeek: `https://api.deepseek.com/v1`.
pub fn deepseek(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.deepseek.com/v1", Some(api_key.into()))
}

/// Together AI: `https://api.together.xyz/v1`.
pub fn together(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.together.xyz/v1", Some(api_key.into()))
}

/// Fireworks AI: `https://api.fireworks.ai/inference/v1`.
pub fn fireworks(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new(
        "https://api.fireworks.ai/inference/v1",
        Some(api_key.into()),
    )
}

/// xAI (Grok): `https://api.x.ai/v1`.
pub fn xai(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.x.ai/v1", Some(api_key.into()))
}

/// Perplexity: `https://api.perplexity.ai`.
pub fn perplexity(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.perplexity.ai", Some(api_key.into()))
}

/// OpenRouter (one key, many upstream models): `https://openrouter.ai/api/v1`.
pub fn openrouter(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://openrouter.ai/api/v1", Some(api_key.into()))
}

/// Hugging Face Inference Providers router: `https://router.huggingface.co/v1`.
pub fn huggingface(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://router.huggingface.co/v1", Some(api_key.into()))
}

/// Cohere's OpenAI-compatibility surface: `https://api.cohere.ai/compatibility/v1`.
pub fn cohere(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new(
        "https://api.cohere.ai/compatibility/v1",
        Some(api_key.into()),
    )
}

/// Moonshot AI (Kimi): `https://api.moonshot.ai/v1`.
pub fn moonshot(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.moonshot.ai/v1", Some(api_key.into()))
}

/// Alibaba Qwen via DashScope's compatible mode:
/// `https://dashscope.aliyuncs.com/compatible-mode/v1`.
pub fn qwen(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        Some(api_key.into()),
    )
}

/// A local Ollama daemon: `http://127.0.0.1:11434/v1`, keyless.
pub fn ollama() -> OpenAiCompat {
    OpenAiCompat::new("http://127.0.0.1:11434/v1", None)
}

/// A local LM Studio server: `http://127.0.0.1:1234/v1`, keyless.
pub fn lm_studio() -> OpenAiCompat {
    OpenAiCompat::new("http://127.0.0.1:1234/v1", None)
}

/// A local vLLM server at its default port: `http://127.0.0.1:8000/v1`, keyless.
/// For a remote or authenticated vLLM, use [`OpenAiCompat::new`] directly.
pub fn vllm() -> OpenAiCompat {
    OpenAiCompat::new("http://127.0.0.1:8000/v1", None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_bind_the_documented_endpoints() {
        for (preset, url) in [
            (openai("k"), "https://api.openai.com/v1"),
            (mistral("k"), "https://api.mistral.ai/v1"),
            (groq("k"), "https://api.groq.com/openai/v1"),
            (deepseek("k"), "https://api.deepseek.com/v1"),
            (together("k"), "https://api.together.xyz/v1"),
            (fireworks("k"), "https://api.fireworks.ai/inference/v1"),
            (xai("k"), "https://api.x.ai/v1"),
            (perplexity("k"), "https://api.perplexity.ai"),
            (openrouter("k"), "https://openrouter.ai/api/v1"),
            (huggingface("k"), "https://router.huggingface.co/v1"),
            (cohere("k"), "https://api.cohere.ai/compatibility/v1"),
            (moonshot("k"), "https://api.moonshot.ai/v1"),
            (
                qwen("k"),
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
            ),
            (ollama(), "http://127.0.0.1:11434/v1"),
            (lm_studio(), "http://127.0.0.1:1234/v1"),
            (vllm(), "http://127.0.0.1:8000/v1"),
        ] {
            assert_eq!(preset.base_url(), url);
        }
    }
}
