//! Functions that fill in the address of a known service.
//!
//! Each one returns an [`OpenAiCompat`] that you can configure further. If a service changes its
//! address, or yours is not here, use [`OpenAiCompat::new`].

use super::openai::OpenAiCompat;

/// OpenAI: `https://api.openai.com/v1`
pub fn openai(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.openai.com/v1", Some(api_key.into()))
}

/// Mistral AI: `https://api.mistral.ai/v1`
pub fn mistral(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.mistral.ai/v1", Some(api_key.into()))
}

/// Groq: `https://api.groq.com/openai/v1`
pub fn groq(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.groq.com/openai/v1", Some(api_key.into()))
}

/// DeepSeek: `https://api.deepseek.com/v1`
pub fn deepseek(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.deepseek.com/v1", Some(api_key.into()))
}

/// Together AI: `https://api.together.xyz/v1`
pub fn together(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.together.xyz/v1", Some(api_key.into()))
}

/// Fireworks AI: `https://api.fireworks.ai/inference/v1`
pub fn fireworks(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new(
        "https://api.fireworks.ai/inference/v1",
        Some(api_key.into()),
    )
}

/// xAI: `https://api.x.ai/v1`
pub fn xai(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.x.ai/v1", Some(api_key.into()))
}

/// Perplexity: `https://api.perplexity.ai`
pub fn perplexity(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.perplexity.ai", Some(api_key.into()))
}

/// OpenRouter, many models with one key: `https://openrouter.ai/api/v1`
pub fn openrouter(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://openrouter.ai/api/v1", Some(api_key.into()))
}

/// Hugging Face: `https://router.huggingface.co/v1`
pub fn huggingface(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://router.huggingface.co/v1", Some(api_key.into()))
}

/// Cohere: `https://api.cohere.ai/compatibility/v1`
pub fn cohere(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new(
        "https://api.cohere.ai/compatibility/v1",
        Some(api_key.into()),
    )
}

/// Moonshot AI: `https://api.moonshot.ai/v1`
pub fn moonshot(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new("https://api.moonshot.ai/v1", Some(api_key.into()))
}

/// Qwen at Alibaba Cloud: `https://dashscope.aliyuncs.com/compatible-mode/v1`
pub fn qwen(api_key: impl Into<String>) -> OpenAiCompat {
    OpenAiCompat::new(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        Some(api_key.into()),
    )
}

/// Ollama on this computer, without a key: `http://127.0.0.1:11434/v1`
pub fn ollama() -> OpenAiCompat {
    OpenAiCompat::new("http://127.0.0.1:11434/v1", None)
}

/// LM Studio on this computer, without a key: `http://127.0.0.1:1234/v1`
pub fn lm_studio() -> OpenAiCompat {
    OpenAiCompat::new("http://127.0.0.1:1234/v1", None)
}

/// vLLM on this computer, without a key: `http://127.0.0.1:8000/v1`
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
