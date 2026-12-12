<!-- description: Every way a run, a tool call, a provider or a workflow can end, and what to do about each. -->
<!-- tags: polarstrike-agentic, Reference, Errors -->

# Outcomes, events and errors

Most of these enums can gain variants in a later 1.x version, so the compiler asks you for a `_` arm.

## RunOutcome

| Variant | Carries | Use |
| --- | --- | --- |
| `Finished` | `output` | The checked conclusion |
| `Stopped` | `reason` | See [stop reasons](api/limits-and-prices.md#stopreason) |
| `Failed` | `error` | A `RunError`, below |

All three also carry `usage` and `attributions`. Without a `match`, use `output()`, `into_output()`, `stop_reason()`, `failure()`, `usage()` and `attributions()`.

## RunError

| Variant | What happened | What to do |
| --- | --- | --- |
| `Provider` | The model could not be reached or refused the request | Read the `ProviderError` |
| `Recorder` | A step could not be stored | Repair your store. The run stopped on purpose. |
| `Misconfigured` | The run cannot work as it was set up | Read the message and correct the code |
| `Session` | The session was driven in the wrong order | Only when you drive it by hand |

## ProviderError

| Variant | What happened | Retried by `RetryProvider` |
| --- | --- | --- |
| `Transport` | No connection, or it was lost | Yes |
| `RateLimited` | Too many requests, with the time to wait if the provider gave one | Yes |
| `Status` | Another HTTP error | For 408, 409 and server errors |
| `Malformed` | The answer was not what the API promises | No |
| `NoContent` | The model returned no text, for example because it refused | No |
| `UnsupportedInput` | The provider cannot take this input, such as an attachment in a system message | No |

`is_retryable()` and `retry_after()` give you the same information in code.

## ToolDenial

A refused or failed tool call reaches the model as a result and does not end the run. When you call `dispatch` yourself, `refusal.kind()` gives you the reason:

| Variant | What happened |
| --- | --- |
| `UnknownTool` | No tool with this name is registered |
| `EffectfulNotAllowed` | The tool changes something and the registry does not allow effects |
| `MissingPermissions` | The caller lacks the permissions it lists |
| `NotRepeatable` | This exact call already ran in this run |
| `LedgerFull` | The registry tracks its maximum number of calls or runs. [Retire finished runs](../security/permissions-and-effects.md#retire-runs-in-a-long-lived-service). |
| `TimedOut` | The tool took too long. Whether it had an effect is unknown. |
| `InvalidInput` | Your tool rejected the input |
| `Failed` | Your tool returned an error |
| `Panicked` | Your tool panicked. The run continues, and this is a bug to fix. |

## RunnerEvent

From a [streamed run](../running/streaming.md), in order:

| Event | When |
| --- | --- |
| `ModelRoundStarted` | A request goes to the model |
| `ContextOverBudget` | The conversation is still too long after shortening |
| `TokenDelta` | A piece of the raw reply arrived |
| `AnswerDelta` | A piece of the text for the reader arrived |
| `ToolStarted`, `ToolFinished` | A tool starts, and ends with its time in milliseconds |
| `LedgerDenied` | The ledger refused the next call, with its reason |
| `Finished`, `Stopped`, `Failed` | The run is over |

## GraphOutcome

| Variant | Carries | Use |
| --- | --- | --- |
| `Finished` | `state` | The graph reached the end. Check your state to see whether each step worked. |
| `Interrupted` | `nodes`, `checkpoint` | [Waiting for a person](../workflows/wait-for-a-person.md) |
| `Stopped` | `reason`, `state` | A [limit of the workflow](api/running-a-workflow.md#graphbounds) |
| `Failed` | `error`, `state` | A step returned an error, or a record could not be stored |

## GraphBuildError

| Variant | The mistake |
| --- | --- |
| `Empty`, `NoEntry`, `UnknownEntry` | There are no nodes, no start, or the start does not exist |
| `UnknownSource`, `UnknownTarget` | An edge names a node that does not exist |
| `DanglingNode` | A node has no way out. Add an edge, or one to `END`. |
| `UnreachableNode` | Nothing leads to a node. Often a second `.edge` replaced the first. |
| `NameCollision` | Two steps you gave to a [ready-made shape](../workflows/build-a-workflow.md#start-from-a-ready-made-shape) have the same name |

## Next steps

* [Fix common problems](../help/troubleshooting.md)
* [How a run works](../concepts/how-a-run-works.md)
