<!-- description: Decide whether the framework fits your project, find the parts your case needs, and know what adopting it costs. -->
<!-- tags: polarstrike-agentic, Overview, Use cases -->

# Decide if it fits

This page is for someone choosing a framework. It says when the limits here are worth their cost, what people build with them, and what you take on.

## Choose it when

Two of these are usually enough:

* **A run can do something that matters.** It refunds money, restarts a service or changes a customer's record. The model does not get better, but a bad round can only reach the tools, permissions and limits you gave it.
* **The content may be hostile.** Tickets, web pages, retrieved documents and tool results can all carry text written for the model.
* **Someone will ask what happened.** Each step is recorded while the run goes on, with the model that answered and the version of the prompt.
* **Spending is a limit and not a chart.** Tokens and cost stop a run, and a stopped run says so.

## Choose something else when

* **You need a prototype this week and Python is an option.** A framework with hundreds of ready integrations gets you there faster.
* **The worst case is a poor answer that a person sees at once.** A draft or a summary rarely needs permissions, a ledger and a record.
* **The integrations are the project.** There are no document loaders and no vector database here. You implement a trait over the store you run.
* **You need a long track record.** The first version was published in December 2026. The [promise about stability](../reference/stability.md) is made, but it has not been tested by years of releases yet.

## Find your case

Every example runs offline, with scripted replies.

| You are building | The parts you need | Read | Run |
| --- | --- | --- | --- |
| Triage of tickets or alerts | A typed conclusion, read-only tools, a scanner | [Return a typed conclusion](typed-conclusions.md) | `minimal_loop`, `secrets_and_scanning` |
| An assistant over documents of many customers | A search limited to the caller's realm | [Keep customers apart](../security/keep-customers-apart.md) | `multi_realm_rag` |
| A process where a person approves the risky step | A gate, a checkpoint, a diagram of the workflow | [Ask a person before an action](../tools/approvals.md) | `hitl_approval`, `workflow_review` |
| Support with a fixed budget for each ticket | Prices for each model and a cost ceiling | [Control spending](../running/spending.md) | `cost_governance`, `spend_ledger` |
| A model in a closed network | A session on one side, inference on the other | [Run inference somewhere else](../running/split-execution.md) | `split_relay` |
| A test that blocks a worse prompt | Cases, a judge and gates | [Test and evaluate](../operate/evaluation.md) | `eval_harness` |
| A long run that survives a restart | A checkpoint that keeps its budget | [Pause, resume and cancel](../running/pause-and-resume.md) | `pause_and_resume` |
| Free text into a database row | One extraction with a limited number of repairs | [Extract structured data](../data/extraction.md) | `structured_extraction` |
| A nightly job with an unreliable step | Retries and a fallback as part of the workflow | [Handle failures in a workflow](../workflows/handle-failures.md) | `resilient_workflow` |
| A prompt with other people's text in it | A template that keeps the two apart | [Compose prompts](../data/prompts.md) | `prompt_template` |

Start one with `cargo run --example <name>` in a clone of the repository. [Examples](../reference/examples.md) lists all of them.

## Know what it costs

* **More to write at the start.** A run does not compile without a caller and a recorder.
* **You say what a conclusion is.** For anything but text, you write the description the model sees and the check its reply has to pass.
* **A stop is work for you.** A run that reaches a limit says so instead of guessing. You need a plan for those: a default, another try, or a person.
* **Rust 1.88 and its compile times.** The first build with the HTTP client takes a while. The core alone needs three small dependencies.
* **A smaller ecosystem.** There is one text splitter, no store for conversations and no hosted interface for traces.
* **Two types that change on purpose.** If you list every field of `Bounds` or `StepRecord` in your code, a field added later stops it from compiling. A new limit is a decision you should make and not inherit.
* **Two records you have to ask for.** A [workflow](../workflows/limit-and-record-a-workflow.md#keep-a-record) and a [delegated run](../tools/delegation.md#record-the-inner-run) keep no record until you attach a recorder to them. A single run always does.

## The short version

If an invented answer, an endless loop, an unexpected bill or a decision nobody can explain would be an incident for you, this framework is made for your case. If it would only be a bug report, a lighter tool gets you there faster.

## Try it in an afternoon

**In a clone of the repository**

```sh
cargo run --example minimal_loop
cargo run --example multi_realm_rag
cargo run --example cost_governance
cargo run --example eval_harness
```

The second shows what goes wrong when a search is not limited to the caller. The third moves a run to a more expensive model halfway and shows the ceiling holding. The last one fails on purpose, because a prompt got worse.

To judge the security claims as well, [check the guarantees yourself](../security/check-the-guarantees.md).

## Next steps

* [Install](install.md)
* [Quickstart](quickstart.md)
* [Coming from LangChain](coming-from-langchain.md)
