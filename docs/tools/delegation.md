<!-- description: Let a run hand part of its work to another run with its own model, tools and limits. -->
<!-- tags: polarstrike-agentic, Delegation -->

# Delegate to a specialist

A run with twenty tools and one long prompt does many things badly. Split it: one run leads, and asks a specialist for the parts that need another model, other tools or a tighter limit. To the lead, the specialist is just another tool.

## Create a specialist

`DelegateTool` builds a fresh run for each request and turns its outcome into a result.

**A specialist that reads contracts**

```rust,ignore
let tools = Arc::new(ToolRegistry::new().register(read_contract));

let protocol_tools = Arc::clone(&tools);
let lawyer = DelegateTool::new(
    "contract_specialist",
    "contract_specialist {\"question\": \"<text>\"} answers a question about the contract",
    Arc::new(known::ollama()),
    Arc::clone(&tools),
    ChatParams::new("llama3.2"),
    // Build the specialist's run from the lead's request.
    Arc::new(move |input: &Value| {
        let protocol = JsonProtocol::for_registry(TextAnswer::new(), &protocol_tools);
        let system = format!(
            "You answer questions about one contract. Quote the clause.\n{}",
            protocol.instructions(&protocol_tools.catalog())
        );
        let question = input["question"].as_str().unwrap_or("Summarize the contract.");
        AgenticSession::new(
            SessionConfig::new(protocol)
                .with_bounds(Bounds::default().with_max_total_tokens(30_000)),
            vec![Message::system(system), Message::user(question)],
        )
    }),
    // Say what the lead gets back.
    Arc::new(|outcome: RunOutcome<String>| match outcome {
        RunOutcome::Finished { output, .. } => json!({ "answer": output }),
        RunOutcome::Stopped { reason, .. } => json!({ "stopped": reason.to_string() }),
        RunOutcome::Failed { .. } => json!({ "error": "the specialist is not available" }),
    }),
)
.with_recorder(Arc::new(InMemoryRecorder::new()));

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .instructions("You prepare a reply to the customer. Ask the specialist about the contract.")
    .tool(lawyer)
    .ask("Can the customer cancel this month?")
    .await;
```

Tell the lead the truth when the specialist did not finish. `{"stopped": ...}` lets it try something else or say so. An empty answer would look like a result.

## What the specialist inherits

| | |
| --- | --- |
| Permissions | The specialist acts for the same caller as the lead, and can never do more. |
| Spending | Its tokens and cost count toward the lead's budget. It also has its own limits. |
| Tools | Only what you put in its registry. The lead cannot call them, and it cannot call the lead's. |
| Conversation | Nothing. It sees only the request. Put what it needs into the input. |
| Time | 300 seconds by default, because it is a whole run. Change it with `.with_timeout(...)`. |

The request was written by a model. If it can carry text from outside, add it with a [`GroundingBuilder`](../data/prompts.md#build-a-prompt-in-parts) and `.evidence`, as you would for a customer's message.

A specialist with a long conversation can [shorten it](../data/conversations.md#keep-it-within-the-window) with `.with_context_strategy(...)`.

A specialist can have specialists of its own. Do not let one reach itself through its tools: nothing recognizes the circle, and only the limits end it.

## Specialists that change things

If the specialist's registry allows effects, the lead's registry has to allow them too:

```rust,ignore
let registry = ToolRegistry::new().allow_effectful().register(lawyer);
```

This does not give the lead the specialist's tools. It says that you know this run can cause effects. Without it, the request is refused.

## Record the inner run

`.with_recorder(...)` keeps the specialist's own steps. Without it, the record of the lead shows the request and the answer, and nothing about how the answer came to be.

You can give it the same recorder as the lead. Both number their steps from 1, so each step of the specialist carries its name in `scope`. `run_id`, `scope` and `seq` together tell every step apart.

## When to use a workflow instead

Delegation lets the model decide whether to ask. If the specialist should always be asked, make it a step in a [workflow](../workflows/build-a-workflow.md).

## Next steps

* [Build a workflow](../workflows/build-a-workflow.md)
* [Control spending](../running/spending.md)
* [Keep a record of every step](../operate/records.md)
