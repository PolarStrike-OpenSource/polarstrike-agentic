<!-- description: What to decide, set and watch before real people and real money depend on a run. -->
<!-- tags: polarstrike-agentic, Production -->

# Go to production

A run that works on your machine has answered one question for one person. This page is the list of what changes when it answers thousands.

## Before the first real user

| Decide | Because | Read |
| --- | --- | --- |
| What happens on `Stopped` and `Failed` | Both will happen. An empty screen is also a decision. | [How a run ends](../concepts/how-a-run-works.md#how-a-run-ends) |
| The limits of one run | The defaults are a starting point, not your budget | [Budgets and honest stops](../concepts/budgets.md) |
| Prices for every model, with a high default | Without prices, the cost ceiling never fires | [Control spending](../running/spending.md) |
| A limit per customer or month | A limit on one run does not stop a thousand runs | [Spend ledger](../running/spending.md#set-a-limit-across-runs) |
| Where the caller comes from | Permissions are only as good as the identity behind them | [Build the caller](../security/permissions-and-effects.md#build-the-caller-from-the-request) |
| Which actions wait for a person | Start with all of them and remove the ones nobody ever declines | [Approvals](../tools/approvals.md) |
| Where records go and how long they stay | They hold what your tools returned | [Records](records.md) |

## Share what can be shared

| Create once and share | Create for each run |
| --- | --- |
| The provider, with its wrappers | The caller |
| The recorder | The session, or the builder |
| Tools that hold a connection | The run id |
| The idempotency store and the ledger | |

A provider keeps its connections open, so a new one for each request is slow. A `RateLimitedProvider` or a `FallbackProvider` that is created for each run forgets what it learned.

A registry that is shared between runs remembers them. [Retire the ones that are over](../security/permissions-and-effects.md#retire-runs-in-a-long-lived-service).

## Run more than one copy

Runs are independent, so copies need no coordination, with three exceptions. Each needs a store that all copies use:

* [Which effects already ran](../security/permissions-and-effects.md#survive-a-restart), if a run can move to another copy.
* [What a customer has spent](../running/spending.md#set-a-limit-across-runs).
* [Checkpoints](../running/pause-and-resume.md) of runs that wait.

To shut down without losing work, stop accepting requests, wait for the runs that are nearly done, and save a checkpoint of the others.

## Watch these signals

| Signal | What it tells you |
| --- | --- |
| The share of runs that end as `Stopped`, by reason | A rise in `RepairsExhausted` often means a model or a prompt changed. A rise in `WallClockExceeded` points to a slow model or tool. |
| `Model changed` notes | Your fallback is in use, or a gateway sends requests somewhere else |
| Refusals for missing permissions | A model is being pushed toward tools the caller may not use |
| Scanner hits and removed fence markers | Someone is writing text for the model |
| Cost per run, compared with last week | A longer prompt or a new tool is more expensive than you thought |
| `tracked_runs()` of a shared registry | Finished runs are not being retired |

## Update the model or the prompt

Change one thing at a time, give the prompt a [new version](../data/prompts.md#give-a-prompt-a-version) and run your [evaluation](evaluation.md) first. Send a small share of runs to the new version and compare the records by `prompt_version`.

## Update the crate

Checkpoints and records written by one 1.x version can be read by every later one, so waiting runs survive an update. [Versions and stability](../reference/stability.md) says what else is promised.

## Next steps

* [Security model](../security/security-model.md)
* [Keep a record of every step](records.md)
* [Fix common problems](../help/troubleshooting.md)
