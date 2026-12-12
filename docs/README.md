<!-- description: What polarstrike-agentic is, when to reach for it, and where to start reading. -->
<!-- tags: polarstrike-agentic, Overview -->

# polarstrike-agentic

polarstrike-agentic is a Rust framework for software that lets a language model call tools and take actions. You decide what the model may do, how much it may spend and what counts as an answer. The framework holds the run to those decisions and records every step.

It is open source under MIT or Apache 2.0, works with hosted and local models, and needs no account or service of ours.

**src/main.rs**

```rust
use polarstrike_agentic::prelude::*;

#[tokio::main]
async fn main() {
    // A local model served by Ollama. Any other provider fits the same line.
    let provider = known::ollama();

    // Who the run acts for, and where its record goes. Both are required.
    let caller = Caller::new("question-1");
    let recorder = InMemoryRecorder::new();

    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("llama3.2"),
        RunContext::new(&caller, &recorder),
    )
    .instructions("You are a concise, accurate science tutor.")
    .ask("Why is the sky blue?")
    .await;

    match outcome {
        RunOutcome::Finished { output, .. } => println!("{output}"),
        RunOutcome::Stopped { reason, .. } => println!("stopped: {reason}"),
        RunOutcome::Failed { error, .. } => println!("failed: {error}"),
    }
}
```

## What it gives you

| You need | What the framework does |
| --- | --- |
| A model that cannot do more than you allowed | Only tools you registered can run. Tools that change something need an explicit opt-in, and every call is checked against the permissions of the person or service the run acts for. |
| Content you did not write to stay content | Tool results, documents and memories enter the prompt inside a marked boundary that the content itself cannot close. |
| A limit on every run | Rounds, tool calls, time, tokens and cost all have a ceiling. A run that reaches one stops and says which. |
| Answers you can use in code | You define what a valid conclusion is. A reply that does not match is repaired a limited number of times, then the run stops. It never invents a result. |
| To know what happened | Every step is recorded as it happens, with the model that served it. If a step cannot be recorded, the run does not continue. |
| Tests without a network | The reasoning loop performs no input or output of its own, so you can drive it with scripted replies in an ordinary unit test. |

## When to use something else

Choose a framework with a larger catalog of ready-made integrations if you need dozens of document loaders or hosted vector stores out of the box. Here `Retriever` and `MemoryStore` are traits you implement for the store you already run.

If a wrong answer is the worst that can happen and a person always sees it first, the limits here cost you more code than they save.

## Where to start

| You want to | Read |
| --- | --- |
| Decide whether it fits your project | [Decide if it fits](get-started/use-cases.md) |
| Find the counterpart of what you use today | [Coming from LangChain](get-started/coming-from-langchain.md) |
| Add the crate to a project | [Install](get-started/install.md) |
| Run something in five minutes, with or without a model | [Quickstart](get-started/quickstart.md) |
| Let the model call your code | [Add a tool](get-started/add-a-tool.md) |
| Get a typed value instead of text | [Return a typed conclusion](get-started/typed-conclusions.md) |
| Understand the loop before you build on it | [How a run works](concepts/how-a-run-works.md) |
| Review what it defends against, and what it does not | [Security model](security/security-model.md) |
| Connect your model, or write your own provider | [Connect a model](models/providers.md) |
| Let a person approve an action | [Ask a person before an action](tools/approvals.md) |
| Wire several steps together | [Build a workflow](workflows/build-a-workflow.md) |
| Prepare a service for real traffic | [Go to production](operate/production.md) |
| Run a program for the case you have | [Examples](reference/examples.md) |
| Look up a type or a function | [API reference](reference/api/README.md) |

## How the samples are written

The Rust samples in this space are compiled against the published crate, and the whole programs are run. A sample with a `main` function is a whole program you can paste and run. A shorter one shows only the lines that matter and assumes what the [Quickstart](get-started/quickstart.md) sets up: `provider`, `params`, `caller` and `recorder`.

The [API reference](reference/api/README.md) explains every public type and function. It is written in the source code itself, so [docs.rs](https://docs.rs/polarstrike-agentic) and your editor show the same text.

## Next steps

* [Install](get-started/install.md)
* [Quickstart](get-started/quickstart.md)
* [How a run works](concepts/how-a-run-works.md)
