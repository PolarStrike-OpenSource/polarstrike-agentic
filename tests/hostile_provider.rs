//! Hostile-endpoint conformance for the shipped transport, over real sockets.
//!
//! The pure parse helpers are unit-tested beside their code, which is exactly the layer
//! where nothing goes wrong. These tests drive the REAL `OpenAiCompat` adapter (the
//! lingua-franca wire shape, shared verbatim by the Azure adapter) against a live local
//! server telling every wire-level lie a broken or malicious backend can tell: truncated
//! JSON, wrong-typed fields, a body that dies mid-read, an empty body, bytes that are not
//! UTF-8, a flood past the response cap, and token usage in the wrong JSON type. Every
//! case must come back as a typed [`ProviderError`], never a panic, never a hang, never
//! fabricated content, and the usage case must still arm the session's spend gate.

#![cfg(feature = "client")]

// The lib's test scaffolding, compiled into this test crate by path: the module is
// `#[cfg(test)]` inside the library, so an integration test cannot import it and must
// include the source. Its own unit tests ride along and re-run here; they are
// self-contained and cheap, and one source of truth beats a diverging copy.
#[path = "../src/testing.rs"]
mod testing;

use polarstrike_agentic::prelude::*;
use testing::{MockResponse, MockServer};

/// The adapter under test, pointed at the local server, with transport retries off so a
/// failure is observed on its first occurrence instead of after silent re-attempts.
fn adapter(server: &MockServer) -> OpenAiCompat {
    OpenAiCompat::new(server.base_url(), None).with_transport_retries(0)
}

async fn chat(server: &MockServer) -> Result<ChatReply, ProviderError> {
    adapter(server)
        .chat(&ChatParams::new("m"), &[Message::user("hi")])
        .await
}

/// Guards the closed-world contract of the response parser at the transport level: a body
/// that is complete on the wire but structurally a lie, cut-off JSON, fields of the wrong
/// type, no choices, no body at all, must be `Malformed`, and `Malformed` must not be
/// retryable (the endpoint would tell the identical lie again, and each retry burns
/// budget while hiding the real defect).
#[tokio::test]
async fn bodies_that_lie_about_their_shape_come_back_as_malformed_never_as_a_panic() {
    let bodies = [
        // JSON that stops mid-token yet arrives whole (a proxy that flushed a partial
        // upstream buffer as a complete 200).
        r#"{"choices":[{"message":{"content":"trunca"#,
        // The content is present but not a string.
        r#"{"choices":[{"message":{"content":42}}]}"#,
        // `choices` is an object, not an array.
        r#"{"choices":{"first":{"message":{"content":"hi"}}}}"#,
        // The message is null.
        r#"{"choices":[{"message":null}]}"#,
        // No choices at all.
        r#"{"choices":[]}"#,
        // A 200 with nothing in it.
        "",
        // Valid JSON that is not an object.
        "null",
    ];
    for body in bodies {
        let server = MockServer::with(MockResponse::json(body)).await;
        let error = chat(&server)
            .await
            .expect_err("a structurally-broken body must not yield a reply");
        assert!(
            matches!(error, ProviderError::Malformed),
            "body {body:?} produced {error:?}"
        );
        assert!(
            !error.is_retryable(),
            "a malformed body must not be re-requested: {body:?}"
        );
    }
}

/// Guards the non-UTF-8 path end to end: `String` cannot even carry this body, so it can
/// only be exercised over a real socket. The read must fail closed as `Malformed`, never
/// panic in the decoder, and never launder mojibake into model-visible content.
#[tokio::test]
async fn non_utf8_bytes_from_a_broken_endpoint_are_malformed_not_a_crash() {
    let mut body = br#"{"choices":[{"message":{"content":""#.to_vec();
    body.extend_from_slice(&[0xff, 0xfe, 0x9f, 0x80]);
    body.extend_from_slice(br#""}}]}"#);
    let server = MockServer::with(
        MockResponse::octets(200, body).header("content-type", "application/json"),
    )
    .await;

    let error = chat(&server)
        .await
        .expect_err("invalid UTF-8 must not become a reply");
    assert!(matches!(error, ProviderError::Malformed), "{error:?}");
}

/// Guards the classification of a mid-read death: a body that stops short of what it
/// promised is a transport fault, retryable, matching the streamed path, and never a
/// short reply, because a complete-looking prefix handed to the protocol would let a
/// dropped connection impersonate a real answer.
#[tokio::test]
async fn a_success_body_that_dies_mid_read_is_a_transport_error_never_a_short_reply() {
    let server = MockServer::with(
        MockResponse::json(r#"{"choices":[{"message":{"content":"the full answer"}}]}"#)
            .truncated_after(12),
    )
    .await;

    let error = chat(&server)
        .await
        .expect_err("a dying body must not yield a reply");
    assert!(matches!(error, ProviderError::Transport(_)), "{error:?}");
    assert!(
        error.is_retryable(),
        "a dropped connection is transient and may be re-attempted"
    );
}

/// Guards that the ADAPTER actually wires the response byte cap, the helper takes the cap
/// as a parameter and is unit-tested with small values beside its code, but only a real
/// over-cap body through `OpenAiCompat::chat` proves the production constant (32 MiB) is
/// passed at all. `Malformed`, not `Transport`, so nothing re-downloads the flood.
#[tokio::test]
async fn a_flood_past_the_response_cap_is_refused_as_malformed_not_read_whole() {
    // One MiB past the transport's 32 MiB `MAX_RESPONSE_BYTES`.
    let flood = 33 * 1024 * 1024;
    let server = MockServer::with(MockResponse::json(format!(
        r#"{{"pad":"{}"}}"#,
        "x".repeat(flood)
    )))
    .await;

    let error = chat(&server)
        .await
        .expect_err("an over-cap body must be refused");
    assert!(matches!(error, ProviderError::Malformed), "{error:?}");
    assert!(
        !error.is_retryable(),
        "retrying would re-download the flood"
    );
}

/// Guards the spend gate against the quiet failure this file exists for: several proxy
/// gateways stringify token counts and at least one llama.cpp build sends floats, and an
/// `as_u64`-only parser accounted every such round at zero, silently disabling
/// `max_total_tokens` and `max_cost_micros` on exactly the loose backends this adapter
/// targets. Wrong-typed counts must coerce end to end (socket → adapter → session), while
/// a null usage stays an honest, unreported zero, absent and wrong-typed are different
/// facts.
#[tokio::test]
async fn usage_reported_in_the_wrong_json_type_by_a_live_endpoint_still_arms_the_spend_gate() {
    let server = MockServer::start(vec![
        MockResponse::json(
            r#"{"model":"proxy-1","choices":[{"message":{"content":"acknowledged"}}],"usage":{"prompt_tokens":"120000","completion_tokens":5.9}}"#,
        ),
        MockResponse::json(
            r#"{"model":"proxy-1","choices":[{"message":{"content":"acknowledged"}}],"usage":null}"#,
        ),
    ])
    .await;
    let provider = adapter(&server);
    let params = ChatParams::new("m");
    let messages = [Message::user("hi")];

    let coerced = provider
        .chat(&params, &messages)
        .await
        .expect("a well-shaped reply parses");
    // The string coerces; the float truncates toward zero, never rounds up to a count
    // nobody reported.
    assert_eq!(
        (coerced.prompt_tokens, coerced.completion_tokens),
        (120_000, 5)
    );

    let unreported = provider
        .chat(&params, &messages)
        .await
        .expect("a null usage is not an error");
    assert_eq!(
        (unreported.prompt_tokens, unreported.completion_tokens),
        (0, 0),
        "absent usage is honestly unreported, not invented"
    );

    // The teeth: the coerced counts must reach the session's hard ceiling. Under the old
    // zeroing behaviour this reply accrued nothing and the session sailed on.
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new()))
            .with_bounds(Bounds::default().with_max_total_tokens(10)),
        vec![Message::system("contract"), Message::user("grounding")],
    );
    assert!(matches!(session.start(), Turn::CallModel));
    let turn = session
        .feed_model_reply(ModelReply::from(&coerced))
        .expect("feeding a reply is legal here");
    assert!(
        matches!(
            turn,
            Turn::Stopped {
                reason: StopReason::TokenBudgetExhausted
            }
        ),
        "a misreported round sailed past the token ceiling: {turn:?}"
    );
    assert_eq!(session.usage().prompt_tokens, 120_000);
    assert_eq!(session.usage().completion_tokens, 5);
}
