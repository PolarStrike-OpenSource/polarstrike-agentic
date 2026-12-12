<!-- description: How the crate is put together: a core without network, a ring of adapters around it, and the decisions behind both. -->
<!-- tags: polarstrike-agentic, Concepts, Architecture -->

# Architecture

The crate has two layers. The core decides what happens next and cannot reach the network. Around it sits everything that can: providers, tools, stores and the runner. This page explains why, and where your code goes.

## The two layers

| Layer | Holds | Needs |
| --- | --- | --- |
| Core | Sessions, the reply protocol, limits, prompts, fences, scanners, step records | `serde`, `serde_json` and `thiserror` |
| Client, on by default | Providers, tools, the runner, workflows, memory, retrieval, evaluation, the spend ledger | `tokio`, `reqwest` and `rustls` |

The core compiles without the client and is tested that way. If you only need the reasoning loop, take [the core alone](../reference/feature-flags.md#the-core-without-features).

## The decisions behind it

**The loop is data.** A session is a value with a state, not a function that waits. So it can be driven by a test, written to a database in the middle of a run, or split between two machines, and it behaves the same in each.

**Content from outside is never an instruction.** Every piece of text has an origin. Anything you did not write enters a prompt inside a fence. A scanner that asks no model can look through it. See [Protect a run from hostile content](../security/hostile-content.md).

**There is no run without limits.** Reaching one is a result with a reason. There is no way to build a `Finished` outcome that did not pass your check, so a failure cannot look like an answer.

**The record comes first.** A step is stored before the run continues. It names the model that answered, which is not always the one you asked for.

**Authority comes from you.** A run carries the caller it acts for. Tools are checked against that caller, and nothing the model writes can change it.

**One thing for each job.** A specialist is a tool. A subworkflow is a step. An approval is a saved run. Because these are the parts you already know, they come with the same limits and the same record.

[Why it is built this way](why-it-is-built-this-way.md) tells where these decisions came from.

## Who does what in a turn

| The session | The driver |
| --- | --- |
| Reads the model's reply and decides what it means | Sends the conversation to the model |
| Counts rounds, tokens, cost and time, and stops | Runs the tools, with the [four checks](../security/security-model.md#four-checks-before-a-tool-runs) |
| Fences and shortens every tool result | Stores each step before it goes on |
| Checks the conclusion | Returns the outcome |

The driver never interprets a reply, and the session never makes a call. `Runner` is the driver that comes with the crate. If you [write your own](../running/drive-the-loop.md), the rules stay the same because they are in the session.

## Where your code plugs in

| You bring | Through |
| --- | --- |
| A model the crate has no provider for | `Provider` |
| Actions | `Tool` or `TypedTool` |
| What a conclusion is | `FinishSpec` |
| Your database, for records | `Recorder` |
| Your search and your notes | `Retriever`, `MemoryStore` |
| Identity and permissions | `Caller` |
| A budget for a customer or a month | `SpendLedger` |
| A shared memory of effects | `IdempotencyStore` |

Keys and settings are passed in as values. The crate reads no environment variable and no configuration file. The [API reference](../reference/api/README.md) shows where each type lives.

## What it depends on

Every dependency is code you have to trust, so there are few. The core has three. The client adds an HTTP client, TLS and the parts of an async runtime it needs for timers and locks. Features such as [`schema`, `tracing` and `mcp`](../reference/feature-flags.md) are off until you ask for them.

There is no dependency on a vendor's own SDK. Each provider is one source file that speaks HTTP, and you can read it.

## How the claims are kept

The crate forbids unsafe code and requires documentation for every public item. Before a release, its public API and its stored formats are compared with a recorded copy. For the security guarantees, a script breaks each one in the source and requires a test to fail, because a test that cannot fail proves nothing. You can [run it yourself](../security/check-the-guarantees.md).

## Next steps

* [How a run works](how-a-run-works.md)
* [Security model](../security/security-model.md)
* [Why it is built this way](why-it-is-built-this-way.md)
* [API reference](../reference/api/README.md)
