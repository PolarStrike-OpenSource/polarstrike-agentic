<!-- description: Turn text into vectors and compare them. -->
<!-- tags: polarstrike-agentic, API -->

# Embeddings

`polarstrike_agentic::embedding`

Turns text into vectors, so that texts with a similar meaning can be found.

| Name | What it is for |
| --- | --- |
| [`Embedder`](#embedder) | A model that turns text into vectors |
| [`OpenAiCompatEmbeddings`](#openaicompatembeddings) | An embedding model behind an address that understands `/embeddings` in the style of OpenAI. Ollama, vLLM, Mistral and many others do |
| [`cosine_similarity`](#cosine_similarity) | Compares two vectors |

## Embedder

A model that turns text into vectors.

### embed

```rust,ignore
async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ProviderError>
```

Returns one vector for each text, in the same order.

You have to write it yourself.

## OpenAiCompatEmbeddings

An embedding model behind an address that understands `/embeddings` in the style of OpenAI. Ollama, vLLM, Mistral and many others do.

### new

```rust,ignore
pub fn new(
    base_url: impl Into<String>,
    api_key: Option<String>,
    model: impl Into<String>,
) -> OpenAiCompatEmbeddings
```

Creates one for an address such as `http://127.0.0.1:11434/v1` and a model. Pass `None` if no key is needed.

### with_http_client

```rust,ignore
pub fn with_http_client(self, http: reqwest::Client) -> OpenAiCompatEmbeddings
```

Uses your own HTTP client, for example with a proxy or a private certificate authority. Its time limit replaces the one of this crate, so set one.

## cosine_similarity

```rust,ignore
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32
```

Compares two vectors. 1 means the same direction, 0 means nothing in common, and -1 means the opposite.

If the vectors cannot be compared, for example because their lengths differ, the result is 0.

```rust,ignore
use polarstrike_agentic::embedding::cosine_similarity;

assert!((cosine_similarity(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-6);
assert!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
```

## Next steps

* [Answer from your documents](../../data/retrieval.md)
