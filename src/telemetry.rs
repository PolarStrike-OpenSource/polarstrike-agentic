//! Spans for tracing, with the names of the OpenTelemetry conventions for generative AI.
//!
//! With the feature `tracing`, the crate creates a span for each run, each call of a model and
//! each tool. It sends nothing anywhere. Connect a `tracing` subscriber that exports to the
//! place you use. Prompts and results of tools are not part of a span.
//!
//! The names are available without the feature too, for spans of your own.

/// The values of `gen_ai.operation.name`.
pub mod operation {
    /// A call of a model.
    pub const CHAT: &str = "chat";
    /// A call of a tool.
    pub const EXECUTE_TOOL: &str = "execute_tool";
    /// A whole run.
    pub const INVOKE_WORKFLOW: &str = "invoke_workflow";
}

/// The names of the fields in a span.
pub mod attribute {
    /// What the span is about.
    pub const OPERATION_NAME: &str = "gen_ai.operation.name";
    /// The provider that answered.
    pub const PROVIDER_NAME: &str = "gen_ai.provider.name";
    /// The model you asked for.
    pub const REQUEST_MODEL: &str = "gen_ai.request.model";
    /// The model that answered.
    pub const RESPONSE_MODEL: &str = "gen_ai.response.model";
    /// The tokens sent.
    pub const INPUT_TOKENS: &str = "gen_ai.usage.input_tokens";
    /// The tokens received.
    pub const OUTPUT_TOKENS: &str = "gen_ai.usage.output_tokens";
    /// The name of the tool.
    pub const TOOL_NAME: &str = "gen_ai.tool.name";
    /// How the call of the tool ended.
    pub const TOOL_RESULT: &str = "gen_ai.tool.call.result";
}

/// The values of `TOOL_RESULT`. Refused calls have their own value, so you can watch them
/// separately from failures.
pub mod tool_result {
    /// The tool returned a result.
    pub const OK: &str = "ok";
    /// The tool ran and failed.
    pub const ERROR: &str = "error";
    /// The registry refused the call.
    pub const DENIED: &str = "denied";
}

/// Creates the span for a call of a model. Add who answered with [`record_chat_reply`]
/// afterwards.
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

/// Adds who answered and how many tokens were used.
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

/// Adds which provider was asked when there was no reply.
#[cfg(feature = "tracing")]
pub fn record_chat_failure(span: &tracing::Span, provider: &str) {
    span.record(attribute::PROVIDER_NAME, provider);
}

/// Creates the span for a call of a tool. `ToolRegistry::dispatch` does this for you.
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

/// Creates the span for a whole run.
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
