<!-- description: The fields of a recorded step and a recorded workflow node, and every number in the usage of a run. -->
<!-- tags: polarstrike-agentic, Reference, Records -->

# Records and usage

## StepRecord

| Field | Type | What it holds |
| --- | --- | --- |
| `seq` | number | The place of the step in its run, from 1 |
| `kind` | `Invoke`, `Finish` or `Note` | What kind of step it is |
| `title` | text | A short name, such as `Tool: order_status` |
| `tool` | text, optional | The tool, on an `Invoke` step |
| `input` | JSON, optional | What the model sent |
| `evidence` | JSON, optional | What came back, cut to the size the model saw |
| `note` | text, optional | An explanation, such as why the run stopped |
| `source` | text | What wrote the step |
| `duration` | duration, optional | How long a tool took |
| `attribution` | `model` and `provider`, optional | What served the model round behind this step |
| `prompt_version` | text, optional | The version you gave the prompt |
| `run_id`, `realm`, `principal` | text, optional | Who the run acted for |
| `recorded_at_ms` | number, optional | When it was recorded, in milliseconds since 1970 |
| `scope` | text, optional | The name of the [specialist](../tools/delegation.md) that wrote the step. Empty for the run itself. |

The runner fills in the caller and the time. When you [drive a session by hand](../running/drive-the-loop.md), they are empty until you set them with `step.stamped(...)`.

**One step as JSON**

```json
{
  "seq": 1,
  "kind": "invoke",
  "tool": "order_status",
  "title": "Tool: order_status",
  "input": { "order_id": "A-1001" },
  "evidence": { "status": "in transit", "arrives": "Thursday" },
  "run_id": "support-1",
  "recorded_at_ms": 1765540800000
}
```

The sample leaves out the fields that are empty or explained above.

## NodeRecord

| Field | What it holds |
| --- | --- |
| `seq` | The place in the workflow, from 1 |
| `super_step` | The round of steps it belongs to |
| `node` | The name of the node |
| `kind` | `Ran`, `Failed`, `Interrupted` or `Note` |
| `duration`, `note` | How long it took, and an explanation |
| `run_id`, `realm`, `principal`, `recorded_at_ms` | The same as in a `StepRecord` |
| `scope` | The path of the nested workflows the step is in, such as `review/legal`. Empty for the outer workflow. |

In both records, `seq` alone does not identify a row. Use `run_id`, `scope` and `seq` together.

## Usage

| Field or method | What it counts |
| --- | --- |
| `prompt_tokens`, `completion_tokens` | Tokens you paid for |
| `total_tokens()` | Both together. The token ceiling checks this number. |
| `cached_tokens` | Tokens of replies from your own response cache |
| `observed_tokens()` | `total_tokens()` and `cached_tokens` together |
| `cache_read_tokens`, `cache_write_tokens` | Tokens the provider read from or wrote to its prompt cache |
| `cache_hit_percent()` | The share of the prompt that came from the provider's cache |
| `cost_micros` | The cost in millionths of your currency. Zero without prices. |
| `model_rounds`, `tool_invocations` | Model calls and tool calls |
| `model_time_ms`, `tool_time_ms` | Time spent waiting for each |
| `first_response_ms` | Time until the first reply |

## Next steps

* [Keep a record of every step](../operate/records.md)
* [Control spending](../running/spending.md)
