//! OpenTelemetry GenAI spans, emitted through `tracing` so the crate exports nothing itself.
//!
//! A run produces three things worth seeing in a trace: the model rounds, the tool calls, and
//! the workflow that contains them. This module emits exactly those, named and attributed
//! according to the [OpenTelemetry GenAI semantic
//! conventions](https://github.com/open-telemetry/semantic-conventions-genai), so a span from
//! this crate lands in the same dashboards as one from any other instrumented system.
//!
//! # Why this is `tracing` and not an OpenTelemetry dependency
//!
//! Libraries instrument; applications export. Taking `opentelemetry`, `opentelemetry_sdk` and
//! an OTLP exporter into *this* crate's dependency tree would be a poor trade in particular,
//! because a tight, audited tree is part of what it is selling, and it would force one
//! exporter, one runtime, and one release cadence on every consumer.
//!
//! So the crate emits `tracing` spans carrying the conventional field names, and the consumer
//! bridges them with [`tracing-opentelemetry`](https://docs.rs/tracing-opentelemetry), which
//! is the standard Rust path and is about ten lines:
//!
//! ```ignore
//! // In the APPLICATION, not this crate.
//! use tracing_subscriber::layer::SubscriberExt;
//!
//! let tracer = opentelemetry_otlp::new_pipeline()
//!     .tracing()
//!     .install_batch(opentelemetry_sdk::runtime::Tokio)?;
//!
//! tracing::subscriber::set_global_default(
//!     tracing_subscriber::registry()
//!         .with(tracing_opentelemetry::layer().with_tracer(tracer)),
//! )?;
//! // Every span below now reaches your collector, with the GenAI attributes intact.
//! ```
//!
//! Nothing here requires that bridge. With a plain `fmt` subscriber the same spans print
//! locally; with no subscriber at all they cost approximately nothing.
//!
//! # What is emitted
//!
//! | Span | When | Key attributes |
//! |---|---|---|
//! | `chat {model}` | one per model round, from the `Runner` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.response.model`, `gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens` |
//! | `execute_tool {tool}` | one per tool dispatch, from `ToolRegistry::dispatch`, including dispatches made directly, outside any run | `gen_ai.tool.name`, `gen_ai.tool.call.result` (`ok` / `error` / `denied`) |
//! | `invoke_workflow {name}` | the consumer wraps a run with `workflow_span` | `gen_ai.operation.name` |
//!
//! `gen_ai.provider.name` names the endpoint that **served**, which through a failover chain
//! is not knowable when the round starts, see `chat_span` for why that is worth a paragraph.
//!
//! (Those three are plain code spans rather than intra-doc links on purpose: the functions
//! live behind the `tracing` feature, and a link from these always-present module docs would
//! be an unresolved-link warning in every build that leaves the feature off.)
//!
//! Two deliberate departures from the conventions, both worth stating because a reader
//! checking this against the spec will notice:
//!
//! * **`invoke_workflow`** is used for a whole run, rather than the convention's
//!   autonomy-flavoured alternative. A run here is a bounded workflow with a declared budget
//!   and a schema-validated conclusion, which `invoke_workflow` describes accurately, and
//!   the alternative spelling is a term this estate forbids in source. The convention's
//!   orchestration-level values are marked *development* stability in any case, so this is
//!   not a departure from anything settled; the `chat` and token-usage attributes, which are
//!   the stable ones, are used verbatim.
//! * **No prompt or completion content is put on a span.** The conventions define optional
//!   content-capture events, and this crate does not emit them. Content is exactly what the
//!   trust model treats as untrusted and what a credential leak would ride on; putting it in
//!   a trace exports it to wherever traces go, usually with weaker access control than the
//!   audit trail. [`StepRecord`](crate::step::StepRecord) is where content belongs, and it
//!   stays under the consumer's `Recorder` (client ring).
//!
//!   **One exception, stated because a sweeping "never" would be false.** When a reply fails
//!   to parse as an action, the session emits a `tracing` *event* carrying a scrubbed,
//!   300-character excerpt of that reply. A protocol violation is the one case where an
//!   operator cannot diagnose anything without seeing what the model actually said, a
//!   refusal, prose, half a JSON object, and the alternative is a metric that says
//!   "something went wrong" forever. It is an event rather than a span attribute, but under
//!   `tracing-opentelemetry` an event becomes a span event, so it does reach the collector:
//!   treat trace access as content access. The excerpt passes through
//!   [`scrub`](crate::secret::scrub) before it is bounded.
//!
//! Token counts, model identity and outcomes are metadata, not content, so those do travel.

/// The `gen_ai.operation.name` values this crate emits.
pub mod operation {
    /// One model round trip.
    pub const CHAT: &str = "chat";
    /// One tool dispatch.
    pub const EXECUTE_TOOL: &str = "execute_tool";
    /// One bounded run, containing its rounds and tools.
    pub const INVOKE_WORKFLOW: &str = "invoke_workflow";
}

/// Attribute keys, spelled once so a typo cannot silently produce an unqueryable span.
pub mod attribute {
    /// The operation this span represents.
    pub const OPERATION_NAME: &str = "gen_ai.operation.name";
    /// The provider that served the round (the adapter that actually ran).
    pub const PROVIDER_NAME: &str = "gen_ai.provider.name";
    /// The model the caller asked for.
    pub const REQUEST_MODEL: &str = "gen_ai.request.model";
    /// The model the endpoint reported serving, which is not always the one requested.
    pub const RESPONSE_MODEL: &str = "gen_ai.response.model";
    /// Prompt tokens.
    pub const INPUT_TOKENS: &str = "gen_ai.usage.input_tokens";
    /// Completion tokens.
    pub const OUTPUT_TOKENS: &str = "gen_ai.usage.output_tokens";
    /// The tool being executed.
    pub const TOOL_NAME: &str = "gen_ai.tool.name";
    /// How a tool call ended: `ok`, `error`, or `denied`.
    pub const TOOL_RESULT: &str = "gen_ai.tool.call.result";
}

/// How a tool dispatch ended, as the value of [`attribute::TOOL_RESULT`].
///
/// `denied` is separated from `error` on purpose: a tool the registry refused is a *policy*
/// outcome, and an operator watching for excessive-agency signals wants to filter on it
/// without wading through ordinary failures.
pub mod tool_result {
    /// The tool ran and returned.
    pub const OK: &str = "ok";
    /// The tool ran and failed.
    pub const ERROR: &str = "error";
    /// The registry refused the call, unknown name, missing permission, non-repeatable.
    pub const DENIED: &str = "denied";
}

/// Emit a `chat {model}` span for one model round.
///
/// Returns the span so the caller can record the provider, the response model and the usage
/// once the reply is in, none of which are known when the round starts.
///
/// # Why the provider is not an argument
///
/// It would be easy to name the provider here, from the configured adapter. It would also be
/// wrong in the configuration this crate recommends: a
/// `FallbackProvider` cannot say which endpoint
/// will serve until one does, so it reports `Provider::id`'s
/// `"unknown"` default, and every decorator above it faithfully passes that up. A trace whose
/// `gen_ai.provider.name` reads `unknown` on every span is worse than no attribute, it looks
/// like coverage. So the field is declared empty and filled from
/// `ChatReply::provider`, which is the endpoint that
/// actually ran, or by [`record_chat_failure`] when nothing served at all.
#[cfg(feature = "tracing")]
#[must_use]
pub fn chat_span(request_model: &str) -> tracing::Span {
    // The convention is `{operation} {request model}`. `Empty` fields are declared up front
    // because `tracing` cannot add fields to a span after creation.
    tracing::info_span!(
        "gen_ai.chat",
        otel.name = format!("{} {request_model}", operation::CHAT),
        { attribute::OPERATION_NAME } = operation::CHAT,
        { attribute::PROVIDER_NAME } = tracing::field::Empty,
        { attribute::REQUEST_MODEL } = request_model,
        { attribute::RESPONSE_MODEL } = tracing::field::Empty,
        { attribute::INPUT_TOKENS } = tracing::field::Empty,
        { attribute::OUTPUT_TOKENS } = tracing::field::Empty,
    )
}

/// Record the reply's attribution and usage onto a [`chat_span`].
///
/// `provider` is the endpoint that *served*, not the adapter that was configured, pass
/// `ChatReply::provider`.
#[cfg(feature = "tracing")]
pub fn record_chat_reply(
    span: &tracing::Span,
    provider: &str,
    response_model: &str,
    input: u64,
    output: u64,
) {
    span.record(attribute::PROVIDER_NAME, provider);
    span.record(attribute::RESPONSE_MODEL, response_model);
    span.record(attribute::INPUT_TOKENS, input);
    span.record(attribute::OUTPUT_TOKENS, output);
}

/// Record who was *asked* onto a [`chat_span`] whose round produced no reply.
///
/// A round that timed out or errored still names a provider, so the span is queryable
/// alongside the successful ones rather than dropping out of a `group by provider`.
#[cfg(feature = "tracing")]
pub fn record_chat_failure(span: &tracing::Span, provider: &str) {
    span.record(attribute::PROVIDER_NAME, provider);
}

/// Emit an `execute_tool {name}` span for one dispatch.
///
/// Emitted by `ToolRegistry::dispatch` itself rather
/// than by the `Runner`, so a tool called straight from a workflow
/// node, or from any other code holding the registry, is instrumented on the same terms as
/// one the model asked for. Instrumenting the caller instead would have made the coverage a
/// property of *how* the tool was reached, which is precisely the detail an operator auditing
/// tool use cannot be expected to know.
#[cfg(feature = "tracing")]
#[must_use]
pub fn tool_span(tool: &str) -> tracing::Span {
    tracing::info_span!(
        "gen_ai.execute_tool",
        otel.name = format!("{} {tool}", operation::EXECUTE_TOOL),
        { attribute::OPERATION_NAME } = operation::EXECUTE_TOOL,
        { attribute::TOOL_NAME } = tool,
        { attribute::TOOL_RESULT } = tracing::field::Empty,
    )
}

/// Emit an `invoke_workflow {name}` span covering a whole run.
#[cfg(feature = "tracing")]
#[must_use]
pub fn workflow_span(name: &str) -> tracing::Span {
    tracing::info_span!(
        "gen_ai.invoke_workflow",
        otel.name = format!("{} {name}", operation::INVOKE_WORKFLOW),
        { attribute::OPERATION_NAME } = operation::INVOKE_WORKFLOW,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_operation_values_match_the_convention_vocabulary() {
        // These strings are a wire contract with every dashboard and alert that queries them,
        // so they are pinned here rather than left to a refactor.
        assert_eq!(operation::CHAT, "chat");
        assert_eq!(operation::EXECUTE_TOOL, "execute_tool");
        assert_eq!(operation::INVOKE_WORKFLOW, "invoke_workflow");
    }

    #[test]
    fn the_attribute_keys_match_the_genai_convention_names() {
        // A typo here produces spans that export cleanly and are unqueryable, which is worse
        // than no instrumentation because it looks like coverage.
        assert_eq!(attribute::OPERATION_NAME, "gen_ai.operation.name");
        assert_eq!(attribute::PROVIDER_NAME, "gen_ai.provider.name");
        assert_eq!(attribute::REQUEST_MODEL, "gen_ai.request.model");
        assert_eq!(attribute::RESPONSE_MODEL, "gen_ai.response.model");
        assert_eq!(attribute::INPUT_TOKENS, "gen_ai.usage.input_tokens");
        assert_eq!(attribute::OUTPUT_TOKENS, "gen_ai.usage.output_tokens");
        assert_eq!(attribute::TOOL_NAME, "gen_ai.tool.name");
        assert_eq!(attribute::TOOL_RESULT, "gen_ai.tool.call.result");
    }

    #[test]
    fn a_refused_tool_is_distinguishable_from_a_failed_one() {
        // An operator hunting excessive agency filters on `denied`; folding it into `error`
        // would bury a policy signal under ordinary failures.
        assert_ne!(tool_result::DENIED, tool_result::ERROR);
        assert_eq!(tool_result::DENIED, "denied");
    }

    #[cfg(feature = "tracing")]
    #[test]
    fn constructing_a_span_without_a_subscriber_cannot_panic() {
        // With no subscriber installed these are near-free, and the only way that goes wrong
        // is a panic while building one. That is what running this proves, and it is all it
        // proves -- which is why the name no longer claims the other half.
        //
        // This test used to be called `the_spans_carry_the_conventional_name_and_are_cheap_
        // without_a_subscriber` and asserted nothing at all. Its own comment said "the point
        // of the test is that constructing them cannot panic and the otel.name follows
        // `{operation} {model}`". A test can verify the first half by running. Nothing read
        // the second, and the test that named it passed anyway.
        let chat = chat_span("gpt-4o-mini");
        record_chat_reply(&chat, "openai", "gpt-4o-mini-2024", 10, 5);
        record_chat_failure(&chat_span("gpt-4o-mini"), "openai");
        let _tool = tool_span("lookup");
        let _flow = workflow_span("triage");
    }

    /// `otel.name` is `{operation} {target}` on every span this module emits.
    ///
    /// It is what an OpenTelemetry exporter uses as a span's display name, so it is what
    /// every dashboard and alert groups by. Reordering it to `{target} {operation}`, or
    /// dropping the target, regroups every chart at once and breaks nothing that would say
    /// so. The sibling test pinning `operation::CHAT` to `"chat"` cannot see it either: the
    /// constant stays right while the composition moves.
    ///
    /// Captured with a subscriber written here rather than a `tracing-subscriber` dev
    /// dependency. This needs one field off one span, and a crate that gates what it depends
    /// on should not take a dependency to read a string it wrote itself.
    #[cfg(feature = "tracing")]
    #[test]
    fn every_span_carries_the_conventional_otel_name() {
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Names(Arc<Mutex<Vec<String>>>);

        impl Names {
            fn push(&self, value: String) {
                self.0.lock().expect("the captured names").push(value);
            }
        }

        impl tracing::field::Visit for Names {
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                if field.name() == "otel.name" {
                    self.push(value.to_string());
                }
            }
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                // A `String` field may arrive either way depending on how `tracing` decides
                // to record it; taking both is how this stays a test of the NAME rather than
                // a test of that decision.
                if field.name() == "otel.name" {
                    self.push(format!("{value:?}").trim_matches('"').to_string());
                }
            }
        }

        struct Capture(Names);

        impl tracing::Subscriber for Capture {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, attrs: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                let mut names = self.0.clone();
                attrs.record(&mut names);
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn event(&self, _: &tracing::Event<'_>) {}
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
        }

        let names = Names::default();
        tracing::subscriber::with_default(Capture(names.clone()), || {
            let chat = chat_span("gpt-4o-mini");
            record_chat_reply(&chat, "openai", "gpt-4o-mini-2024", 10, 5);
            record_chat_failure(&chat_span("gpt-4o-mini"), "openai");
            let _tool = tool_span("lookup");
            let _flow = workflow_span("triage");
        });

        let captured = names.0.lock().expect("the captured names").clone();
        assert_eq!(
            captured,
            vec![
                "chat gpt-4o-mini".to_string(),
                "chat gpt-4o-mini".to_string(),
                "execute_tool lookup".to_string(),
                "invoke_workflow triage".to_string(),
            ],
            "every span names itself `{{operation}} {{target}}`, in the order they were opened \
             - and `record_chat_reply` opens none of its own"
        );
    }
}
