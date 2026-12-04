//! Text embeddings: the vector interface behind semantic memory and retrieval.
//!
//! An [`Embedder`] turns texts into fixed-dimension vectors. The framework defines the
//! trait, one wire adapter ([`OpenAiCompatEmbeddings`], the `/embeddings` shape served
//! by OpenAI, Mistral, Together, Ollama, vLLM, LM Studio and most gateways), and the
//! [`cosine_similarity`] scoring primitive. Retrieval built on top
//! ([`VectorMemory`](crate::memory::VectorMemory)) stays honest about trust: whatever an
//! embedding index returns enters prompts as **fenced, untrusted evidence**, similarity
//! is relevance, never authority.

use crate::provider::BuildHttpClient;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

/// The `async_trait` attribute macro, re-exported beside [`Embedder`] so an embedding
/// transport can be written with `#[polarstrike_agentic::embedding::embedding_async_trait]`
/// and no direct `async-trait` dependency, the same convention as
/// [`tool_async_trait`](crate::tool::tool_async_trait).
pub use async_trait::async_trait as embedding_async_trait;

use crate::provider::ProviderError;
use crate::secret::SecretString;

/// A text-embedding transport: `texts` in, one vector per text out, order preserved.
#[async_trait]
pub trait Embedder: Send + Sync {
    /// Embed every text. The result has exactly one vector per input, same order.
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ProviderError>;
}

/// An OpenAI-compatible `/embeddings` endpoint bound to one model.
#[derive(Debug, Clone)]
pub struct OpenAiCompatEmbeddings {
    base_url: String,
    api_key: Option<SecretString>,
    model: String,
    http: Result<reqwest::Client, String>,
}

impl OpenAiCompatEmbeddings {
    /// An adapter for `base_url` (e.g. `https://api.openai.com/v1`,
    /// `http://127.0.0.1:11434/v1`) embedding with `model`. Pass `None` for keyless
    /// local endpoints.
    ///
    /// The key is contained in a [`SecretString`] the moment it arrives, so it cannot reach
    /// a log through this adapter's `Debug`.
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build_http_client();
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.map(Into::into),
            model: model.into(),
            http,
        }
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
    /// error is carried to the call rather than panicking. Routed through the provider
    /// module's `transport_error` so it is scrubbed and bounded like any other transport
    /// failure, the builder's message can name a caller-supplied `base_url`.
    fn client(&self) -> Result<&reqwest::Client, ProviderError> {
        self.http
            .as_ref()
            .map_err(|why| crate::provider::transport_error(why))
    }
}

/// Parse an `/embeddings` response into vectors ordered by the response's `index` field
/// (providers may answer out of order). Pure, and strict: a missing vector for any input
/// is malformed, silent dimensional gaps must not reach similarity scoring.
pub(crate) fn parse_embeddings_response(
    value: &Value,
    expected: usize,
) -> Result<Vec<Vec<f32>>, ProviderError> {
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or(ProviderError::Malformed)?;
    let mut vectors: Vec<Option<Vec<f32>>> = vec![None; expected];
    for entry in data {
        let index = entry
            .get("index")
            .and_then(Value::as_u64)
            .ok_or(ProviderError::Malformed)? as usize;
        let embedding = entry
            .get("embedding")
            .and_then(Value::as_array)
            .ok_or(ProviderError::Malformed)?
            .iter()
            .map(|v| v.as_f64().map(|f| f as f32))
            .collect::<Option<Vec<f32>>>()
            .ok_or(ProviderError::Malformed)?;
        if index >= expected || embedding.is_empty() {
            return Err(ProviderError::Malformed);
        }
        vectors[index] = Some(embedding);
    }
    vectors
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(ProviderError::Malformed)
}

#[async_trait]
impl Embedder for OpenAiCompatEmbeddings {
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ProviderError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let body = json!({ "model": self.model, "input": texts });
        let url = format!("{}/embeddings", self.base_url);
        let mut request = self.client()?.post(&url).json(&body);
        if let Some(key) = &self.api_key {
            // The one place the key leaves containment: building the header that needs it.
            request = request.bearer_auth(key.expose());
        }
        let response = request
            .send()
            .await
            .map_err(|error| crate::provider::transport_error(&error))?;
        if !response.status().is_success() {
            // The shared mapper, exactly as every chat adapter uses it: it scrubs the body
            // BEFORE bounding it (an endpoint echoes the credential that failed) and turns a
            // 429 into `RateLimited` carrying the server's `Retry-After`.
            return Err(crate::provider::error_from_response(response).await);
        }
        let value =
            crate::provider::read_json_body(response, crate::provider::MAX_RESPONSE_BYTES).await?;
        parse_embeddings_response(&value, texts.len())
    }
}

/// Cosine similarity of two vectors in `[-1, 1]`.
///
/// Anything that cannot yield a real answer scores `0.0`, an honest "no signal", never a
/// panic and **never a NaN**: mismatched dimensions, an empty or zero vector, and any input
/// carrying a NaN or infinity. That last case is the one worth naming. `f32::total_cmp`
/// orders a positive NaN above every real number, so a ranking built on a NaN score puts
/// the poisoned vector **first**, and in retrieval, first place is what an attacker is
/// aiming at, because that is what reaches the prompt.
///
/// # Examples
///
/// ```
/// use polarstrike_agentic::embedding::cosine_similarity;
///
/// assert!((cosine_similarity(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-6);
/// assert!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
/// ```
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut norm_a, mut norm_b) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    let score = dot / (norm_a.sqrt() * norm_b.sqrt());
    // A NaN or infinite component poisons the arithmetic, and NaN is far worse than wrong
    // here: `f32::total_cmp` orders a positive NaN ABOVE every real number, so a ranking
    // built on this would put the poisoned vector first. Retrieval feeds the prompt, so
    // first place is the attacker's goal.
    //
    // `VectorMemory` happens to survive it, its `score > min_score` filter is false for
    // NaN, but that is an accident of comparison semantics, not a guard, and this function
    // is public: anything ranking on it directly inherits the ordering. Zero is what the
    // doc above promises, so zero is what a non-finite result returns.
    if score.is_finite() { score } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poisoned_vector_scores_no_signal_instead_of_ranking_first() {
        // A NaN or infinite component poisons the arithmetic, and the result is not merely
        // wrong: `total_cmp` sorts a positive NaN ABOVE 1.0, so a ranking would put the
        // poisoned vector at the top. Retrieval feeds the prompt, so the top is the target.
        //
        // `VectorMemory` survives this only by accident, `score > min_score` is false for
        // NaN, but `cosine_similarity` is public, and anything ranking on it directly
        // inherits the ordering.
        let good = [1.0f32, 0.0, 0.0];
        for hostile in [
            vec![f32::NAN, 0.0, 0.0],
            vec![f32::INFINITY, 0.0, 0.0],
            vec![f32::NEG_INFINITY, 0.0, 0.0],
            vec![f32::MAX, f32::MAX, f32::MAX],
        ] {
            let score = cosine_similarity(&good, &hostile);
            assert!(
                score.is_finite(),
                "a hostile vector produced {score}, which sorts above every real score"
            );
            assert_eq!(score, 0.0, "the documented answer for no signal is zero");
        }
        // An ordinary pair is unaffected.
        assert!((cosine_similarity(&good, &[1.0, 0.0, 0.0]) - 1.0).abs() < 1e-6);
    }

    use crate::testing::{MockResponse, MockServer};

    /// Shaped like a real vendor key so the scrubber has something to actually recognise.
    const TEST_KEY: &str = "sk-live-embed-0123456789abcdefghij";

    /// Two vectors answered OUT of index order, the way a batching endpoint replies.
    const TWO_VECTORS: &str =
        r#"{"data":[{"index":1,"embedding":[0.0,1.0]},{"index":0,"embedding":[1.0,0.0]}]}"#;

    #[test]
    fn embeddings_responses_reorder_by_index_and_reject_gaps() {
        let value = json!({ "data": [
            { "index": 1, "embedding": [0.0, 1.0] },
            { "index": 0, "embedding": [1.0, 0.0] },
        ]});
        let vectors = parse_embeddings_response(&value, 2).unwrap();
        assert_eq!(vectors[0], vec![1.0, 0.0]);
        assert_eq!(vectors[1], vec![0.0, 1.0]);

        // A missing vector is malformed, not a silent gap.
        let short = json!({ "data": [{ "index": 0, "embedding": [1.0] }] });
        assert!(matches!(
            parse_embeddings_response(&short, 2),
            Err(ProviderError::Malformed)
        ));
        // An out-of-range index is malformed.
        let wild = json!({ "data": [{ "index": 7, "embedding": [1.0] }] });
        assert!(matches!(
            parse_embeddings_response(&wild, 1),
            Err(ProviderError::Malformed)
        ));
    }

    #[test]
    fn cosine_scores_direction_and_degrades_honestly() {
        assert!((cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert!((cosine_similarity(&[1.0, 0.0], &[-1.0, 0.0]) + 1.0).abs() < 1e-6);
        // Mismatched dimensions and zero vectors are "no signal", not a panic.
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 0.0]), 0.0);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        assert_eq!(cosine_similarity(&[], &[]), 0.0);
    }

    #[test]
    fn a_zero_vector_on_either_side_scores_zero_rather_than_nan() {
        // Both norms are guarded, not just the query's: the STORED vector is the one an
        // outside embedder produced, and a zero-norm record would make the score `0/0`.
        // A NaN here is not a cosmetic wart, `VectorMemory` filters on `score >
        // min_score` (NaN compares false, so the record vanishes) and then sorts with
        // `total_cmp`, which orders NaN *after* every real score. The failure would look
        // like "the index quietly forgot a record", which is the hardest kind to find.
        let query_zero = cosine_similarity(&[0.0, 0.0], &[1.0, 2.0]);
        let record_zero = cosine_similarity(&[1.0, 2.0], &[0.0, 0.0]);
        assert!(!query_zero.is_nan() && !record_zero.is_nan());
        assert_eq!(query_zero, 0.0);
        assert_eq!(record_zero, 0.0);
        // A mismatched-dimension pair is the other degenerate case: two different models'
        // vectors in one index must score "no signal" instead of panicking on the zip.
        assert_eq!(cosine_similarity(&[1.0, 2.0, 3.0], &[1.0, 2.0]), 0.0);
    }

    #[tokio::test]
    async fn the_embeddings_wire_carries_the_model_the_batch_and_a_bearer_key() {
        let server = MockServer::with(MockResponse::json(TWO_VECTORS)).await;
        // A trailing slash on the configured base is the commonest copy-paste; left
        // untrimmed it produces `//embeddings`, which some gateways 404.
        let embedder = OpenAiCompatEmbeddings::new(
            format!("{}/", server.base_url()),
            Some(TEST_KEY.to_string()),
            "text-embedding-3-small",
        );
        let vectors = embedder
            .embed(&["alpha".to_string(), "beta".to_string()])
            .await
            .unwrap();

        let request = server.first_request();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/embeddings");
        let expected_header = format!("Bearer {TEST_KEY}");
        assert_eq!(
            request.header("authorization"),
            Some(expected_header.as_str())
        );
        let body = request.json();
        assert_eq!(body["model"], json!("text-embedding-3-small"));
        // The whole batch goes in ONE request: one vector per input, same order, is the
        // trait's contract, and a per-text request would silently break it under retry.
        assert_eq!(body["input"], json!(["alpha", "beta"]));

        // The response answered index 1 first; the caller still gets input order.
        assert_eq!(vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    }

    #[tokio::test]
    async fn a_keyless_endpoint_sends_no_authorization_header_at_all() {
        // Local runtimes (Ollama, LM Studio, vLLM) take no key. `None` has to mean "omit
        // the header", an empty `Bearer ` is a malformed credential that several
        // gateways answer with a 401 that reads like a wrong key.
        let server = MockServer::with(MockResponse::json(
            r#"{"data":[{"index":0,"embedding":[0.5,0.5]}]}"#,
        ))
        .await;
        OpenAiCompatEmbeddings::new(server.base_url(), None, "nomic-embed-text")
            .embed(&["alpha".to_string()])
            .await
            .unwrap();
        assert!(server.first_request().header("authorization").is_none());
    }

    #[tokio::test]
    async fn an_empty_batch_never_reaches_the_network() {
        // An empty input is a 400 on the real API and a billed round trip on a proxy, so
        // the short-circuit is behaviour worth pinning: the server must record NOTHING.
        let server = MockServer::with(MockResponse::json(TWO_VECTORS)).await;
        let vectors = OpenAiCompatEmbeddings::new(server.base_url(), None, "m")
            .embed(&[])
            .await
            .unwrap();
        assert!(vectors.is_empty());
        assert!(
            server.requests().is_empty(),
            "an empty batch still hit the endpoint: {:?}",
            server.requests()
        );
    }

    #[tokio::test]
    async fn a_rejected_key_echoed_in_the_error_body_is_scrubbed_before_the_caller_sees_it() {
        // OpenAI's own 401 payload quotes the offending key back at you, and consumers log
        // `ProviderError` verbatim, so this adapter's error type is a live disclosure
        // path. Revert the body to the raw `response.text()` it used to carry and the
        // first assertion fails.
        let payload = json!({
            "error": {
                "code": "invalid_api_key",
                "message": format!("Incorrect API key provided: {TEST_KEY}")
            }
        })
        .to_string();
        let server = MockServer::with(MockResponse::status(401, payload)).await;
        let error = OpenAiCompatEmbeddings::new(
            server.base_url(),
            Some(TEST_KEY.to_string()),
            "text-embedding-3-small",
        )
        .embed(&["alpha".to_string()])
        .await
        .unwrap_err();

        match &error {
            ProviderError::Status { status, body } => {
                assert_eq!(*status, 401);
                assert!(!body.contains(TEST_KEY), "the key survived: {body}");
                assert!(!body.contains("sk-live"), "a key prefix survived: {body}");
                // Scrubbing must not cost the operator the real reason.
                assert!(
                    body.contains("invalid_api_key"),
                    "the diagnostic was lost: {body}"
                );
            }
            other => panic!("expected a status error, got {other:?}"),
        }
        // A bad key is refused identically forever; retrying burns budget and hides it.
        assert!(!error.is_retryable());
    }

    #[tokio::test]
    async fn a_rate_limited_batch_carries_the_servers_own_retry_delay() {
        // Embedding a corpus is exactly the workload that trips a per-minute quota. The
        // 429 has to arrive as `RateLimited` with the advertised delay, or a retry layer
        // has nothing to honour and guesses, hammering an endpoint that just said wait.
        let server = MockServer::with(
            MockResponse::status(429, r#"{"error":{"message":"rate limit reached"}}"#)
                .header("retry-after", "7"),
        )
        .await;
        let error = OpenAiCompatEmbeddings::new(server.base_url(), None, "m")
            .embed(&["alpha".to_string()])
            .await
            .unwrap_err();
        assert!(error.is_retryable());
        assert_eq!(error.retry_after(), Some(Duration::from_secs(7)));
    }

    #[tokio::test]
    async fn a_body_that_is_not_the_embeddings_shape_is_malformed_not_a_panic() {
        // A gateway that answers 200 with an HTML error page, or a model that streams
        // prose, must degrade to a typed error, never a partial vector fed into scoring.
        let server = MockServer::start(vec![
            MockResponse::json("<html>502 upstream</html>"),
            MockResponse::json(r#"{"object":"list"}"#),
        ])
        .await;
        let embedder = OpenAiCompatEmbeddings::new(server.base_url(), None, "m");
        assert!(matches!(
            embedder.embed(&["alpha".to_string()]).await,
            Err(ProviderError::Malformed)
        ));
        // 200 with a well-formed JSON body that simply has no `data` is equally malformed.
        assert!(matches!(
            embedder.embed(&["alpha".to_string()]).await,
            Err(ProviderError::Malformed)
        ));
    }

    #[tokio::test]
    async fn an_unreachable_endpoint_is_a_retryable_transport_error() {
        // Bind and immediately release a port so the address is real and nothing answers,
        // the connect refusal a restarting local embedding server produces.
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = dead.local_addr().unwrap();
        drop(dead);

        let error = OpenAiCompatEmbeddings::new(format!("http://{address}"), None, "m")
            .embed(&["alpha".to_string()])
            .await
            .unwrap_err();
        match &error {
            ProviderError::Transport(message) => assert!(!message.is_empty()),
            other => panic!("expected a transport error, got {other:?}"),
        }
        // A connect failure is transient by nature, the retry layer depends on this.
        assert!(error.is_retryable());
    }

    #[test]
    fn the_api_key_never_appears_in_the_adapters_debug_rendering() {
        // `OpenAiCompatEmbeddings` derives `Debug`, and adapters end up inside spans, panic
        // messages and `{:?}` logs. Holding the key as a `SecretString` is the only thing
        // keeping it out of all of them: revert that field to a plain `String` and the
        // first assertion fails immediately.
        let embedder = OpenAiCompatEmbeddings::new(
            "https://api.openai.test/v1",
            Some(TEST_KEY.to_string()),
            "text-embedding-3-small",
        );
        let rendered = format!("{embedder:?}");
        assert!(!rendered.contains(TEST_KEY), "the key leaked: {rendered}");
        assert!(
            rendered.contains("REDACTED"),
            "no redaction marker: {rendered}"
        );
        // The non-secret configuration stays visible, redaction is not blindness.
        assert!(rendered.contains("text-embedding-3-small"));
        assert!(rendered.contains("https://api.openai.test/v1"));
    }

    #[tokio::test]
    async fn a_client_that_could_not_be_built_errors_instead_of_panicking() {
        // The twin of the same test on `OpenAiCompat`. Six adapters build a fallible client
        // from a constructor that returns `Self`; proving the carried error on one of them
        // says nothing about the other five, and "the defence was applied to one of the
        // twins" is the defect this crate finds in itself most often.
        let adapter = OpenAiCompatEmbeddings {
            base_url: "http://127.0.0.1:1".into(),
            api_key: None,
            model: "m".into(),
            http: Err(
                "builder exploded https://user:sk-live-abcdef0123456789ABCDEF@gw.example.com/"
                    .into(),
            ),
        };
        let error = adapter
            .embed(&["hello".to_string()])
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
