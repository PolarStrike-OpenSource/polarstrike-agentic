<!-- description: The JSON a model replies with, what the framework accepts around it, and what happens to a reply that does not fit. -->
<!-- tags: polarstrike-agentic, Reference, Protocol -->

# Reply protocol

A model answers every request with one JSON object. `AgenticBuilder` explains the format to the model for you. You need this page when you write scripted replies for a test, a worker for [split execution](../running/split-execution.md) or a provider of your own.

## The three replies

**Ask for one tool**

```json
{"action": "tool", "tool": "order_status", "input": {"order_id": "A-1001"}}
```

**Ask for several tools at once**

```json
{"action": "tools", "calls": [
  {"tool": "order_status", "input": {"order_id": "A-1001"}},
  {"tool": "order_status", "input": {"order_id": "A-1002"}}
]}
```

**Conclude**

```json
{"action": "conclude", "answer": "Order A-1001 arrives Thursday."}
```

The fields beside `conclude` are the ones your `FinishSpec` describes. `answer` belongs to `TextAnswer`.

## What is accepted around the object

* Reasoning between `<think>` and `</think>` is removed. An unclosed `<think>` makes the reply invalid.
* A Markdown code block around the object is fine.
* A tool name in the place of the action, such as `{"action": "order_status"}`, is understood when that tool is registered. `AgenticBuilder` and `JsonProtocol::for_registry` set this up.

## What is invalid

| The reply | Why |
| --- | --- |
| Has no JSON object | There is nothing to act on |
| Uses an action that does not exist | Text from a model never becomes a new action |
| Asks for an empty list of tools | It asks for nothing |
| Concludes with fields your check rejects | `validate` returned an error |

Each of these uses one [repair](api/limits-and-prices.md). The model is asked to send exactly one JSON object, without any text around it, and reads the names of your tools again. The reason from your `validate` is not sent. If you want that, [drive the loop yourself](../running/drive-the-loop.md#ask-for-a-better-repair).

The invalid reply and the request to repair it stay in the conversation, so you can read both. They are not steps of the [record](../operate/records.md).

A request for a tool that is not registered is not a repair. It is a refused call, and the model reads the refusal.

## Why a bare tool name needs your permission

Small models often send `{"action": "order_status"}` instead of the full form. The framework accepts that only for names you declared. `AgenticBuilder` and `JsonProtocol::for_registry` declare the names of your registry, and nothing else.

With `JsonProtocol::new` nothing is declared, so such a reply is invalid. Use `with_tool_names(...)` to declare names yourself. A name outside the registry is refused in any case, when the call should run.

## Batches and budgets

If a batch asks for more tools than the run has left, the first ones run and the model is told which were left out. The results come back in the order of the calls.

## Use other words

`JsonProtocol` can use other words than `tool` and `conclude`, for a model that was trained on them:

```rust,ignore
let protocol = JsonProtocol::new(TextAnswer::new()).with_verbs("call", "final");
```

Some small models conclude sooner when they are not told about batches. `without_batch_hint()` leaves that part out.

## Native function calling

When you use [native function calling](../models/providers.md#use-native-function-calling), the provider turns the model's function calls into the same three objects. Sessions, limits and records do not change.

If your `FinishSpec` returns a JSON schema from `schema()`, models that enforce schemas receive it for the conclusion. `validate` still runs on every reply.

## Next steps

* [Return a typed conclusion](../get-started/typed-conclusions.md)
* [Test and evaluate](../operate/evaluation.md)
