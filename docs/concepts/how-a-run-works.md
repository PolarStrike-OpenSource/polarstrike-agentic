<!-- description: What happens between your question and the outcome: the parts of a run, each turn of the loop, and how it ends. -->
<!-- tags: polarstrike-agentic, Concepts -->

# How a run works

A run takes a question and ends with an outcome. In between, the model asks for tools and reads their results until it can conclude, or until it reaches a limit. This page explains the loop, so the rest of the documentation reads easily.

## The session decides, the driver acts

In most frameworks the loop is a function with network calls inside it. Here the loop is a value, `AgenticSession`, that makes no calls at all. It tells you what has to happen next. A driver does it and hands the result back.

That one choice is why the same loop runs unchanged in three places:

* In a unit test, where the replies are strings you wrote.
* In a service, where the `Runner` calls a real model.
* Across machines, where one holds the prompt, the tools and the limits while [another only runs the model](../running/split-execution.md).

`AgenticBuilder` is the short way in. It writes the system prompt, creates the session and drives it with a `Runner`. Most applications need nothing else.

## What the model reads

Before the first call, the conversation has two messages. The builder writes the first one from your instructions, the rules for replies and your tools:

**The start of a run, shortened**

```text
[system]  You answer questions about orders.
          Every reply must be exactly one JSON object:
          to use a tool:  {"action":"tool","tool":"<name>","input":{...}}
          to finish:      {"action":"conclude","answer":"<text>"}
          Tools:
          - order_status {"order_id": "<id>"} returns where the order is
[user]    Where is my order A-1001?
```

There is nothing else. No memory is added behind your back, and you can print the conversation at any point.

## The parts of a run

| Part | What it is |
| --- | --- |
| `Provider` | Sends a conversation to a model and returns its reply, the token counts and the name of the model that answered |
| `FinishSpec` | What a valid conclusion is: the text shown to the model and the check its reply has to pass |
| `ToolRegistry` | The tools the model may ask for, and the rules for running them |
| `Caller` | Who the run acts for: an id for the run, and optionally a realm, a principal and permissions |
| `Recorder` | Where the record of every step goes |
| `Bounds` | The limits: rounds, tool calls, repairs, time, steps, bytes, tokens and cost |

A realm is whatever you keep apart, such as a customer or a workspace. A principal is the person or service behind the request.

## One run, turn by turn

Take the question "Where is my order A-1001?" and one tool, `order_status`.

| The session asks for | The driver does | What comes back | What is recorded |
| --- | --- | --- | --- |
| `CallModel` | Sends the conversation | The model asks for `order_status` with `A-1001` | Nothing yet |
| `RunTools` | Checks the call and runs it | `{"status":"in transit"}` | An `Invoke` step: the input, the result and how long it took |
| `CallModel` | Sends the conversation with the result added | The model concludes | A `Finish` step |
| `Finished` | Returns your typed value | Nothing, the run is over | Nothing more |

Three rules hold at every turn:

* **Text alone never moves the loop.** A reply is either a request for a tool you registered, a conclusion that passes your check, or a violation. A violation gets a limited number of repair requests.
* **A tool result is marked as untrusted before the model reads it.** See [Protect a run from hostile content](../security/hostile-content.md).
* **Every limit is live all the time.** See [Budgets and honest stops](budgets.md).

The model can ask for several tools in one reply. The `Runner` runs them at the same time and returns the results in the order they were asked for, so the conversation does not depend on which tool was fastest.

## How a run ends

| Outcome | What it means | What you do |
| --- | --- | --- |
| `Finished` | The model concluded and the conclusion passed your check | Use `output` |
| `Stopped` | The run reached a limit, a ledger refused more spending, or someone cancelled it | Read `reason`, then choose: a default, a person, or another try |
| `Failed` | Something outside the model went wrong, such as a provider that is down or a record that could not be written | Treat it like any other failure of a dependency |

All three carry the usage and the models that answered. The steps recorded up to that point stay recorded.

**Read an outcome without a match**

```rust,ignore
let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .ask("Where is my order A-1001?")
    .await;

println!("tokens: {}", outcome.usage().total_tokens());
println!("served by: {:?}", outcome.attributions());
if let Some(reason) = outcome.stop_reason() {
    println!("stopped: {reason}");
}
```

## Next steps

* [Protect a run from hostile content](../security/hostile-content.md)
* [Budgets and honest stops](budgets.md)
* [Drive the loop yourself](../running/drive-the-loop.md)
