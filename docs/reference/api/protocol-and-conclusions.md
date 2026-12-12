<!-- description: How a reply is read, and how you describe your own result. -->
<!-- tags: polarstrike-agentic, API -->

# Protocol and conclusions

`polarstrike_agentic::protocol`

How a reply of the model becomes an action: call a tool, call several, or conclude.

A reply that is none of these never does anything. The model is asked to send it again.

Small models often write the name of a tool where the action belongs: `{"action": "order_status"}`. That is accepted only for names you declared, for example with `JsonProtocol::for_registry`. Any other name is an invalid reply.

| Name | What it is for |
| --- | --- |
| [`FinishSpec`](#finishspec) | Describes your own result: what the model is told about it, and how it is checked |
| [`TextAnswer`](#textanswer) | A result that is just text |
| [`JsonProtocol`](#jsonprotocol) | The protocol of this crate |
| [`ToolCall`](#toolcall) | One call of a tool that the model asks for |
| [`Action`](#action) | What a valid reply can ask for |
| [`partial_string_field`](#partial_string_field) | Reads a text field out of JSON that has not completely arrived |
| [`StreamProjector`](#streamprojector) | Reads the answer out of a reply that is still arriving |
| [`Protocol`](#protocol) | A way to talk to the model: the instructions for its replies, and how they are read |
| [`extract_json`](#extract_json) | Finds the JSON object in a reply, even if there is text, a code fence or a `<think>` block around it |

## FinishSpec

Describes your own result: what the model is told about it, and how it is checked.

| Type | What it is |
| --- | --- |
| `Output` | The type of the result. |

### contract

```rust,ignore
fn contract(&self) -> String
```

Returns the text that tells the model which fields to write, which values are allowed and in which range.

The model sees only this, so it has to say everything that [`validate`](#validate) checks.

You have to write it yourself.

### validate

```rust,ignore
fn validate(&self, value: &Value) -> Result<Self::Output, String>
```

Checks the object of the model and turns it into your type.

**Errors.** Return an error for everything you do not want. The reply then counts as invalid, and the model may try again. The session does not send it your reason. To send it, drive the session yourself and use [`Protocol::repair_prompt_for`](#repair_prompt_for).

You have to write it yourself.

### schema

```rust,ignore
fn schema(&self) -> Option<Value>
```

Returns a JSON Schema of the result. Only native function calling uses it, and some providers enforce it.

It does not replace [`validate`](#validate), because not every provider enforces it and the default protocol does not send it.

```rust,ignore
struct Triage;
impl FinishSpec for Triage {
    type Output = String;
    fn contract(&self) -> String { "\"verdict\":\"benign|suspicious\"".into() }
    fn validate(&self, value: &Value) -> Result<String, String> {
        value.get("verdict").and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "`verdict` is required".to_string())
    }
    fn schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": { "verdict": { "enum": ["benign", "suspicious"] } },
            "required": ["verdict"],
            "additionalProperties": false,
        }))
    }
}
assert!(Triage.schema().is_some());
```

It has a default, so you can leave it out.

### streaming_field

```rust,ignore
fn streaming_field(&self) -> Option<&str>
```

Returns the field with the text that a person reads. `RunnerEvent::AnswerDelta` then contains this text while it arrives. The default is `None`.

It has a default, so you can leave it out.

## TextAnswer

A result that is just text. The model writes it into one field.

### new

```rust,ignore
pub fn new() -> TextAnswer
```

Uses the field `answer`.

### field

```rust,ignore
pub fn field(name: impl Into<String>) -> TextAnswer
```

Uses a field with another name, such as `summary`.

## JsonProtocol

The protocol of this crate. Every reply is one JSON object with an `action`.

Text before and after the object, code fences and complete `<think>` blocks are ignored.

### new

```rust,ignore
pub fn new(spec: S) -> JsonProtocol<S>
```

Creates the protocol for your result, without any names of tools. `for_registry` is better if you have a registry.

### streaming_field

```rust,ignore
pub fn streaming_field(self, field: impl Into<String>) -> JsonProtocol<S>
```

Sets the field whose text is shown while it arrives. [`TextAnswer`](#textanswer) already does this.

### with_tool_names

```rust,ignore
pub fn with_tool_names<I, T>(self, names: I) -> JsonProtocol<S>
where
    I: IntoIterator<Item = T>,
    T: Into<String>,
```

Declares the names of your tools. They are named when a reply has to be repaired, and the short form `{"action": "order_status"}` works for them.

```rust,ignore
let protocol = JsonProtocol::new(Answer).with_tool_names(["rule_history"]);

// A declared name where the action belongs is read as a call.
assert!(matches!(
    protocol.parse(r#"{"action":"rule_history","rule_id":"r-1"}"#),
    Some(Action::Invoke { .. })
));
// Any other name is an invalid reply.
assert!(protocol.parse(r#"{"action":"launch_missiles"}"#).is_none());
```

### tool_names

```rust,ignore
pub fn tool_names(&self) -> Vec<&str>
```

Returns the declared names in alphabetical order.

### with_verbs

```rust,ignore
pub fn with_verbs(self, invoke: impl Into<String>, finish: impl Into<String>) -> JsonProtocol<S>
```

Changes the words for calling a tool and for concluding. The defaults are `tool` and `conclude`.

**Panics.** Panics if a word is empty, if both are the same, or if one of them is `tools`, which is used for several calls.

### without_batch_hint

```rust,ignore
pub fn without_batch_hint(self) -> JsonProtocol<S>
```

Does not tell the model that it can ask for several tools at once. Such replies are still accepted. Small models are often more reliable without the hint.

### spec

```rust,ignore
pub fn spec(&self) -> &S
```

Returns the description of the result.

### for_registry

```rust,ignore
pub fn for_registry(spec: S, registry: &crate::tool::ToolRegistry) -> JsonProtocol<S>
```

Creates the protocol for your result with the names of all tools in a registry.

## ToolCall

One call of a tool that the model asks for.

| Field | Type | What it holds |
| --- | --- | --- |
| `tool` | `String` | The name of the tool. |
| `input` | `Value` | The input. It is `{}` if the model gave none. |

## Action

What a valid reply can ask for. There is nothing else a model can make the run do.

| Case | What it means |
| --- | --- |
| `Invoke { tool, input }` | Run one tool. |
| `InvokeBatch(Vec<ToolCall>)` | Run several tools that do not depend on each other. The session passes them on together as one [`Turn::RunTools`](sessions.md#turn). |
| `Finish { output, raw }` | Conclude. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Invoke.tool` | `String` | The name of the tool. Whether it exists is checked later, by the registry. |
| `Invoke.input` | `Value` | The input. It is `{}` if the model gave none. |
| `Finish.output` | `F` | The result, after your check. |
| `Finish.raw` | `Value` | The object as the model wrote it. It goes into the record. |

## partial_string_field

```rust,ignore
pub fn partial_string_field(buffer: &str, field: &str) -> Option<String>
```

Reads a text field out of JSON that has not completely arrived.

Returns `None` until the field has begun. A character that is only half there is left out until the rest arrives. You need this only for a streaming protocol of your own.

```rust,ignore
use polarstrike_agentic::protocol::partial_string_field;

let partial = r#"{"action":"conclude","answer":"The sky is blue bec"#;
assert_eq!(
    partial_string_field(partial, "answer").as_deref(),
    Some("The sky is blue bec"),
);
// The field has not arrived yet.
assert_eq!(partial_string_field(r#"{"action":"conc"#, "answer"), None);
```

## StreamProjector

```rust,ignore
pub type StreamProjector = Box<dyn FnMut(&str) -> Option<String> + Send>
```

Reads the answer out of a reply that is still arriving.

Call it after each piece with everything received so far. It returns only what is new, or `None` if there is nothing to show.

## Protocol

A way to talk to the model: the instructions for its replies, and how they are read. [`JsonProtocol`](#jsonprotocol) is the one this crate uses.

| Type | What it is |
| --- | --- |
| `Output` | The type of the result. |

### instructions

```rust,ignore
fn instructions(&self, tool_catalog: &str) -> String
```

Returns the part of the system prompt that explains how to reply. `tool_catalog` is the description of the tools.

You have to write it yourself.

### parse

```rust,ignore
fn parse(&self, reply: &str) -> Option<Action<Self::Output>>
```

Reads a reply. `None` means that it is invalid.

You have to write it yourself.

### stream_projector

```rust,ignore
fn stream_projector(&self) -> Option<StreamProjector>
```

Returns a reader for answers that are still arriving. The default is `None`, and then nothing can be shown before the reply is complete.

It has a default, so you can leave it out.

### repair_prompt

```rust,ignore
fn repair_prompt(&self) -> String
```

Returns the message that asks the model to send an invalid reply again.

You have to write it yourself.

### repair_prompt_for

```rust,ignore
fn repair_prompt_for(&self, reply: &str) -> String
```

Returns the same message for one particular reply. [`JsonProtocol`](#jsonprotocol) adds the reason from your [`FinishSpec::validate`](#validate).

The session does not use it. Call it when you drive the session yourself. The model trusts this message, so the reason must not repeat text from the reply.

It has a default, so you can leave it out.

## extract_json

```rust,ignore
pub fn extract_json(text: &str) -> Option<Value>
```

Finds the JSON object in a reply, even if there is text, a code fence or a `<think>` block around it. Returns `None` if there is none, or if a `<think>` block never ends.

If a reply contains several objects, you get the first one.

## Next steps

* [Reply protocol](../../reference/protocol.md)
* [Return a typed conclusion](../../get-started/typed-conclusions.md)
