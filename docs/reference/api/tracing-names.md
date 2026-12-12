<!-- description: Spans and their names for your monitoring. -->
<!-- tags: polarstrike-agentic, API -->

# Tracing

`polarstrike_agentic::telemetry`

Spans for tracing, with the names of the OpenTelemetry conventions for generative AI.

With the feature `tracing`, the crate creates a span for each run, each call of a model and each tool. It sends nothing anywhere. Connect a `tracing` subscriber that exports to the place you use. Prompts and results of tools are not part of a span.

The names are available without the feature too, for spans of your own.

| Name | What it is for |
| --- | --- |
| [`operation`](#operation) | The values of `gen_ai.operation.name` |
| [`attribute`](#attribute) | The names of the fields in a span |
| [`tool_result`](#tool_result) | The values of `TOOL_RESULT` |
| [`chat_span`](#chat_span) | Creates the span for a call of a model |
| [`record_chat_reply`](#record_chat_reply) | Adds who answered and how many tokens were used |
| [`record_chat_failure`](#record_chat_failure) | Adds which provider was asked when there was no reply |
| [`tool_span`](#tool_span) | Creates the span for a call of a tool |
| [`workflow_span`](#workflow_span) | Creates the span for a whole run |

## operation

`polarstrike_agentic::telemetry::operation`

The values of `gen_ai.operation.name`.

| Constant | What it is |
| --- | --- |
| `CHAT` | A call of a model. |
| `EXECUTE_TOOL` | A call of a tool. |
| `INVOKE_WORKFLOW` | A whole run. |

## attribute

`polarstrike_agentic::telemetry::attribute`

The names of the fields in a span.

| Constant | What it is |
| --- | --- |
| `OPERATION_NAME` | What the span is about. |
| `PROVIDER_NAME` | The provider that answered. |
| `REQUEST_MODEL` | The model you asked for. |
| `RESPONSE_MODEL` | The model that answered. |
| `INPUT_TOKENS` | The tokens sent. |
| `OUTPUT_TOKENS` | The tokens received. |
| `TOOL_NAME` | The name of the tool. |
| `TOOL_RESULT` | How the call of the tool ended. |

## tool_result

`polarstrike_agentic::telemetry::tool_result`

The values of `TOOL_RESULT`. Refused calls have their own value, so you can watch them separately from failures.

| Constant | What it is |
| --- | --- |
| `OK` | The tool returned a result. |
| `ERROR` | The tool ran and failed. |
| `DENIED` | The registry refused the call. |

## chat_span

```rust,ignore
pub fn chat_span(request_model: &str) -> tracing::Span
```

Creates the span for a call of a model. Add who answered with [`record_chat_reply`](#record_chat_reply) afterwards.

## record_chat_reply

```rust,ignore
pub fn record_chat_reply(
    span: &tracing::Span,
    provider: &str,
    response_model: &str,
    input: u64,
    output: u64,
)
```

Adds who answered and how many tokens were used.

## record_chat_failure

```rust,ignore
pub fn record_chat_failure(span: &tracing::Span, provider: &str)
```

Adds which provider was asked when there was no reply.

## tool_span

```rust,ignore
pub fn tool_span(tool: &str) -> tracing::Span
```

Creates the span for a call of a tool. `ToolRegistry::dispatch` does this for you.

## workflow_span

```rust,ignore
pub fn workflow_span(name: &str) -> tracing::Span
```

Creates the span for a whole run.

## Next steps

* [Go to production](../../operate/production.md)
