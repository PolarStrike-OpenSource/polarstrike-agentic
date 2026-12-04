# The protocol

Free text can never drive the loop. A model reply either parses into an allow-listed,
validated `Action`, or it is a violation with bounded repair. That single invariant is
what makes tool use safe: a hijacked model can *request* things, never *do* things.

## Public items (`protocol` module)

| Item | What it is |
|---|---|
| `Action<F>` | `Invoke { tool, input }`, `InvokeBatch(Vec<ToolCall>)`, or `Finish { output, raw }` |
| `ToolCall` | One `{tool, input}` element of a batch |
| `FinishSpec` | What a valid conclusion IS: `contract()` (told to the model) + `validate()` (enforced) |
| `TextAnswer` | The shipped free-text spec, so a text run needs no `FinishSpec` of your own |
| `Protocol` | Renders instructions, parses replies, supplies the repair prompt |
| `JsonProtocol<S>` | The JSON action protocol over a `FinishSpec` (verbs configurable, default `tool`/`conclude`) |
| `JsonProtocol::with_tool_names` | **Declare** the names bare-verb recovery may mint, off entirely by default |
| `JsonProtocol::without_batch_hint` | Drop the batch hint from the instructions (small models conclude more reliably without it); parsing still accepts batches |
| `extract_json` | Pull the first JSON object from a reply (`<think>` stripping, fence tolerance) |

## The reply contract

Every reply must be exactly one JSON object:

```json
{"action":"tool","tool":"<name>","input":{...}}
{"action":"tools","calls":[{"tool":"<name>","input":{...}}, ...]}
{"action":"conclude", ...your FinishSpec fields...}
```

The `tools` batch requests several independent lookups in one turn: fewer model rounds,
and, since the whole batch is handed over in one `RunTools` turn, the calls run
concurrently under `Runner`. Results are fed back **in call order regardless of completion
order**, and each is fenced in that order, so two runs over the same inputs produce
byte-identical transcripts. The batch is truncated to the remaining tool budget and the
model is told which calls were dropped; an empty batch is a violation. `ToolCall` is the
batch element type.

Tolerated around the object: reasoning-model `<think>…</think>` blocks and markdown code
fences, the JSON inside is what counts. An *unterminated* think block is a violation
(the reply is unfinished by its own admission).

## Bare-verb recovery, scoped

Small models have two recurring malformations: they put the tool name in the action slot
alongside an explicit `"tool"` field, and they emit a bare no-argument call
(`{"action":"list_tools"}`) with no `tool` field at all. Strictness on the second one turns a
recoverable call into a deterministic strike-out, so the parser can recover it, **but only
for names the consumer declared** through `with_tool_names`, and the list is empty by
default, so recovery is off until you turn it on.

The scoping is the security property. A parser that minted *any* unknown verb into a tool
call let model output name its own actions; recovery of an undeclared verb is now a protocol
violation that gets the repair prompt (which re-states the allow-list) instead. Hand it
`registry.dispatchable_names()` so the parser can never be more permissive than the registry,
or use `AgenticBuilder`, which wires the two together for you. Either way the registry is
the backstop: a recovered name that is not dispatchable is refused at dispatch and comes back
as model-facing evidence.

## Validation is not optional

`FinishSpec::validate` runs on every finish before it becomes an outcome. Out-of-range
confidence, unknown enum values, empty summaries, all violations, all repaired or
honestly stopped. The raw finish object rides alongside the typed output
(`Action::Finish { raw, .. }`) so audit records show exactly what the model produced.

## Repair

A violation appends the protocol's repair prompt and retries, at most
`Bounds::max_repairs` times, then `Stopped(RepairsExhausted)`. Repairs are visible in the
transcript (nothing is silently rewritten).

## Native function-calling

Models tuned for function calling emit more reliable structured calls. The framework
treats that as a **transport concern** so the kernel keeps one protocol:

- `ToolRegistry::native_specs()` renders the registry as OpenAI `tools` specs (each
  tool's `parameters()` schema included).
- `openai::conclude_function_spec(contract)` adds the finish function.
- `OpenAiCompat::with_native_tools(specs)` sends them and **normalizes `tool_calls`
  replies back into the JSON action shape**, a call to `conclude` wins outright (its
  arguments merge into `{"action":"conclude",…}`), a single function becomes
  `{"action":"tool",…}`, and **parallel tool calls** become the `tools` batch shape.

The session, protocol, bounds, and records are completely unchanged in native mode.

### Constraining the conclusion

Every tool on the request carries the schema its registration derived. `conclude` carried
none, `{"type":"object","additionalProperties":true}`, with the whole contract in prose in
its description, so the one reply the run exists to produce was the only unconstrained
thing on the wire.

`FinishSpec::schema()` fixes that, and is opt-in: return a JSON Schema and `native_toolset`
sends it as the function's `parameters`, so a vendor that enforces schemas cannot emit a
finish object `validate` would reject. `None` (the default) keeps the unconstrained shape,
so nothing changes for a spec that cannot describe itself.

**It never replaces `validate`.** The JSON-action protocol sends no functions at all; a
`FallbackProvider` can hand the same run to a different vendor mid-flight, and support is not
uniform; and a schema expresses *shape*, while a contract routinely expresses more than shape,
a confidence in `[0, 1]`, a verdict that must match the evidence cited. It is a narrower
net placed earlier, not a replacement for the one at the end. The contract text stays in the
description either way: a schema says which shapes are legal, not what the fields mean.

## One-shot extraction

For "turn this text into a typed struct" without a tool loop, use `extract::Extractor`:

```rust,ignore
let extractor = Extractor::new(&provider, ChatParams::new("model"));
let (contact, report): (Contact, ExtractReport) = extractor
    .extract("Extract {\"name\": string, \"ip\": string}.", untrusted_text)
    .await?;
```

`report.usage` is the token cost. `report.fence_markers_neutralized` is the one worth
alerting on: text that carries this extractor's own fence markers is trying to close the
untrusted-data boundary early and continue outside it, and ordinary third-party text does not
contain them by accident, so any value above zero is an attempted injection. It is reported
whether or not it would have worked, because the markers were already replaced before the
request was built.

Posture matches the rest of the framework: the input is **fenced as untrusted by
default** (extraction inputs are usually third-party text, exactly where injection
lives), malformed replies get bounded repair, and exhaustion is a typed
`ExtractError::Invalid` carrying the last deserialization error, never a silent `None`.
