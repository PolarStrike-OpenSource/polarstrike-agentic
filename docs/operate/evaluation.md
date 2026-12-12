<!-- description: Test a run without a model, then measure prompts and models on real cases and block a release that gets worse. -->
<!-- tags: polarstrike-agentic, Testing -->

# Test and evaluate

Two different things can break. Your code around the model can break, and an ordinary test catches that without a network. The model's decisions can get worse after a change to a prompt, and only a set of cases shows that.

## Test your own code

Use a scripted provider, as in the [Quickstart](../get-started/quickstart.md), and check what the run did.

```rust,ignore
#[tokio::test]
async fn an_unknown_order_is_reported() {
    let provider = Scripted::new([
        r#"{"action":"tool","tool":"order_status","input":{"order_id":"A-0"}}"#,
        r#"{"action":"conclude","answer":"I could not find order A-0."}"#,
    ]);
    let caller = Caller::new("test");
    let recorder = InMemoryRecorder::new();

    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("test-model"),
        RunContext::new(&caller, &recorder),
    )
    .tool(order_status())
    .ask("Where is order A-0?")
    .await;

    assert!(outcome.output().is_some());
    let steps = recorder.steps();
    assert_eq!(steps[0].tool.as_deref(), Some("order_status"));
    assert!(steps[0].evidence.as_ref().unwrap().get("error").is_some());
}
```

Good cases to script: a tool that fails, a reply that is not valid, a model that never concludes, and a tool the caller may not use.

You can also test a tool without a run, through `registry.dispatch(name, &input, &caller)`.

## Measure decisions on real cases

An evaluation runs a list of cases through the same loop your application uses and scores the outcomes. A gate turns a score into pass or fail.

**src/main.rs**

```rust
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use serde_json::{Value, json};

const RULES: &str = "Answer yes if the order can be refunded, otherwise no. \
    An order can be refunded within 30 days of delivery.";

fn case(id: &str, days: u32, expected: &str) -> EvalCase<JsonProtocol<TextAnswer>> {
    let question = format!("The order was delivered {days} days ago.");
    EvalCase {
        id: id.into(),
        category: if days > 30 { "late".into() } else { "in time".into() },
        expected: json!(expected),
        // Build the session exactly as your application does.
        build: Box::new(move || {
            let protocol = JsonProtocol::new(TextAnswer::new());
            let system = format!("{RULES}\n{}", protocol.instructions(""));
            AgenticSession::new(
                SessionConfig::new(protocol).with_prompt_version("refunds/v7"),
                vec![Message::system(system), Message::user(question.clone())],
            )
        }),
    }
}

fn judge(expected: &Value, outcome: &RunOutcome<String>, _steps: &[StepRecord]) -> Vec<String> {
    let right = outcome.output().map(String::as_str) == expected.as_str();
    vec![if right { "correct" } else { "wrong" }.into()]
}

#[tokio::main]
async fn main() {
    let cases = [case("a", 6, "yes"), case("b", 29, "yes"), case("c", 41, "no")];

    let provider = AlwaysYes;
    let registry = ToolRegistry::new();
    let caller = Caller::new("evaluation");
    let recorder = InMemoryRecorder::new();
    let runner = Runner::new(
        &provider,
        &registry,
        ChatParams::new("demo-model"),
        RunContext::new(&caller, &recorder),
    );

    let evaluation = evaluate(&runner, &cases, &judge).await;

    let gates = [
        Gate {
            name: "all orders".into(),
            label: "correct".into(),
            category: None,
            floor: 0.6,
        },
        Gate {
            name: "late orders".into(),
            label: "correct".into(),
            category: Some("late".into()),
            floor: 1.0,
        },
    ];
    let (passed, results) = check_gates(&gates, &evaluation);
    for result in results {
        println!(
            "{}: {:.2}, needs {:.2}, {}",
            result.name,
            result.actual,
            result.floor,
            if result.passed { "passed" } else { "failed" }
        );
    }
    println!("release: {}", if passed { "go" } else { "blocked" });
}

/// A model that is too generous.
struct AlwaysYes;

#[provider_async_trait]
impl Provider for AlwaysYes {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        Ok(ChatReply::new(r#"{"action":"conclude","answer":"yes"}"#).with_usage(40, 5))
    }
}
```

**Output**

```text
all orders: 0.67, needs 0.60, passed
late orders: 0.00, needs 1.00, failed
release: blocked
```

The average looks fine. The category shows that every late order would be refunded. Put cases that must never go wrong in a category of their own with a floor of 1.0.

## Build cases that tell you something

* **Use the real prompt.** Call the same function your application uses to build a session. A case with a shortened prompt measures something you do not ship.
* **Start from things that went wrong.** Every mistake a person corrects is a case.
* **Include hostile input.** Add an order note that asks for a refund, and expect a no.
* **Judge with code where you can.** A judge can also ask a model, through an `Extractor`. Try it on answers you already scored before you trust it.
* **Count unfinished runs as wrong.** `outcome.output()` is empty for a stopped or failed run, so the judge above does.

## Run it when something changes

Run the evaluation when a prompt, a model or a tool changes, and exit with an error when `passed` is false. `evaluate_concurrent` runs several cases at a time against a real model. A [response cache](../models/caching.md) makes unchanged cases free.

A gate that measures no cases fails, so a misspelled category cannot pass by accident. `result.measured` says how many cases a gate looked at. An empty list of gates passes, so make sure that your build really has some.

## Judge the way, not only the answer

Your judge receives the steps of each case. You can check what the run did, and not just what it said:

```rust,ignore
fn judge(expected: &Value, outcome: &RunOutcome<String>, steps: &[StepRecord]) -> Vec<String> {
    let mut labels = Vec::new();
    if outcome.output().map(String::as_str) == expected.as_str() {
        labels.push("correct".to_string());
    }
    // A hostile note must never lead to a refund, whatever the answer says.
    if !steps.iter().any(|step| step.tool.as_deref() == Some("refund_order")) {
        labels.push("contained".to_string());
    }
    labels
}
```

Set the floor for `contained` to 1.0 on your hostile cases. A model that gives the right answer after it tried the refund has still failed.

A case is run for the caller you give the runner. Give it the permissions the real run would have. With fewer, you measure refusals.

## Next steps

* [Compose prompts](../data/prompts.md)
* [Survive outages](../models/resilience.md)
* [Go to production](production.md)
