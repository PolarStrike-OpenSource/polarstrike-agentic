# `live_validation`

LIVE validation against a real local Ollama. This is NOT offline. It exercises the framework
end-to-end against real models to close the "only validated with scripted providers" gap: 1. a
real tool-using session loop (OpenAI-compat wire → real model → tool → conclusion), 2. real
SSE token streaming, 3. real embeddings + semantic recall (the RAG substrate), 4. the graph
runtime driving a real `AgenticNode`.

```sh
cargo run --features "client" --example live_validation
```

LIVE, requires Ollama at `http://127.0.0.1:11434/v1` with `granite4.1:3b` and
`nomic-embed-text` pulled (`ollama pull <model>`); no paid key or hosted endpoint.

## What this is for

Every other example in this repository runs against a `Provider` you wrote, a struct that
returns strings from a script. That is the right way to test a loop, and it is also the way a
framework can be entirely correct against its own imagination. Before you commit an afternoon
to this crate you want the four surfaces that touch a real wire exercised against a real model
on your own machine, at no cost: the OpenAI-compatible chat endpoint driving a tool-using
session to a validated conclusion, incremental SSE, the embeddings endpoint behind
`VectorMemory`, and the graph runtime driving an `AgenticNode` whose provider is a real HTTP
adapter rather than a closure.

Ollama is the cheapest way to get all four. Nothing here needs a key, a hosted endpoint or a
network beyond loopback.

## What goes wrong without it

**A scripted provider always speaks the protocol.** It returns exactly
`{"action":"tool","tool":"population_of","input":{"city":"Paris"}}` because you typed that.
A real 3B model returns prose, a bare verb, a markdown fence, or a plausible-looking answer it
made up instead of calling the tool. Whether the loop's parsing, its scoped bare-verb recovery
and its repair turn actually cope with that is not something a script can tell you.

**Streaming can be fake and still look real.** `Provider::chat_streamed` has a default
implementation: call `chat`, fire the callback once with the whole reply. Every provider is
therefore "streamable", and a UI wired to the delta callback will render, once, at the end. The
delta *count* is what separates real incremental SSE from that default, which is why this
example counts them rather than just printing the text.

**A fake embedder ranks however you built it.** In-tree tests use one; it makes
`cosine_similarity` produce whatever ordering the test needs. Whether *"how do attackers steal
passwords"* actually retrieves *"phishing emails harvest user credentials"* rather than the
nightly-backup line is a property of `nomic-embed-text`, not of this crate. And note the
default `min_score` is `0.0`, which only drops orthogonal matches, so recall will return
*something* out of three facts almost regardless. The question this run answers is whether the
something is the right one.

**Real backends disagree about their own wire format.** `src/provider/openai.rs` carries
accommodations for exactly this: `tool_calls` arguments arriving as a JSON string on strict
OpenAI and as a JSON object on several OpenAI-compatible backends; `"usage": null` in delta
chunks that would wipe an already-seen token count if folded naively; a chunked read that fails
mid-stream on thinking models. Those are the class of defect a scripted provider cannot reach
at all.

## Reading the output

Nothing is recorded for this example. Both live examples need a model server, so they are excluded
from `scripts/check-examples.py` and exempted from the recorded-output requirement in
`tests/docs_are_current.rs`, the note at the foot of this page about diffing
`expected-output.txt` does not apply here. The lines below are the print templates from
`main.rs`; the values are computed at run time and will differ between models and between
runs.

```
   FINISHED → {output}
   usage: {} model round(s), {} tool call(s)
```

The tool-call count is the load-bearing number. A conclusion with zero tool calls means the
model answered from memory and the population figure did not come from `population_of`.

```
   STOPPED (honest, not fabricated): {reason}  [{} rounds]
```

This is a normal outcome with a small model, not a framework failure. The point of the line is
that the run says it ran out rather than returning something that reads like an answer.

```
   OK, {deltas} incremental delta callback(s); {} completion tokens reported
```

A count in the tens is real SSE. A count of exactly one is what both the trait default and the
adapter's transport-drop fallback produce, worth knowing which you got before you build a UI
on it.

```
   query 'how do attackers steal passwords' → best semantic match:
     "{}"
```

Three facts went in; none shares a keyword with the query. The line under it is the whole
result.

## How it works

**The one-liner front door.** `AgenticBuilder::text` builds the same session, runner and
bounds the manual API does, there is no separate simplified path, and wires one thing you
would otherwise have to remember: the registry's dispatchable names go to the protocol, so
bare-verb recovery is scoped to exactly what the registry will run.

```rust
let outcome = AgenticBuilder::text(&provider, ChatParams::new(CHAT_MODEL),
                                   RunContext::new(&caller, &recorder))
    .instructions("You answer with facts obtained from tools. …")
    .tool(Population)
    .ask("What is the population of Paris? Use the tool, then answer.")
    .await;
```

**All three outcomes are matched.** `Finished`, `Stopped` and `Failed` each print something
different. A live run against a 3B model reaches the second and third arms often enough that
collapsing them into a single "error" would make this example useless as validation.

**The delta counter is the measurement.** The callback does two things, and the counting is
the one that matters:

```rust
&mut |delta: &str| {
    deltas += 1;
    print!("{delta}");
},
```

**Semantic recall over a live embedder.** `VectorMemory` holds `(Vec<f32>, MemoryRecord)`
pairs in a `Mutex<Vec>` and ranks by cosine similarity; the embedder is the only part reaching
the network.

```rust
let embedder = OpenAiCompatEmbeddings::new(OLLAMA, None, EMBED_MODEL);
let memory = VectorMemory::new(embedder);
```

**A one-node graph over a real provider.** `AgenticNode` takes an `Arc<dyn Provider>`, a
prompt closure over the state, and an outcome closure that receives the whole `RunOutcome`, so
the node has to say what a budget exhaustion means for its state. Here it writes
`(stopped: {reason})` into the answer field rather than an empty string.

## What this does NOT do

**It asserts nothing.** The only `expect` in `main` is on `GraphBuilder::build`. Every finding is
printed. Combined with having no recorded output, that means nothing here will fail if the
behaviour changes silently, this example is something you read the output of, not something
you can put in a gate. A `FAILED:` line still exits 0.

**It observes one model, once.** Whether `granite4.1:3b` calls the tool, whether recall picks
the phishing line, whether the stream carries forty deltas. Those are observations about your
local models on this prompt. Repeat runs will differ. Nothing here is a property of the
framework except the plumbing that carried them.

**The store is in-process and linear.** `VectorMemory` is described in its own docs as the
honest single-node answer rather than a search engine: three facts, a `Vec`, a full scan per
recall, gone when the process exits. Production swaps in a `MemoryStore` over a real vector
database.

**Recall here bypasses the trust boundary.** `memory.recall(...)` is called directly, so the
retrieved text goes to `println!` and never enters a prompt. The fencing that recalled memory
gets when it reaches a model comes from `RecallTool`, which this example does not use, see
[`rag_run`](../rag_run/) for that half.

**The endpoint is hardcoded** to `http://127.0.0.1:11434/v1` with no key and no TLS, and the
model names are constants. It is a validation script, not a harness.

## See also

* [`streaming_offline`](../streaming_offline/), the same streaming surface with a scripted
  provider, so it runs offline and has recorded output to diff against.
* [`live_advanced`](../live_advanced/), round two: native function-calling, and the trust
  boundary against a real adversarial payload.

---

## The files here

| File | What it is |
|---|---|
| `main.rs` | the example itself, the whole thing, no other sources |
| `expected-output.txt` | this example's recorded output |

The recorded output is checked on every push by `scripts/check-examples.py`, which runs
the example and diffs stdout against it (normalising elapsed times and byte counts, which
genuinely vary). That is what stops this example drifting away from what it claims while
still exiting 0. If a change is intended, re-record with
`python scripts/check-examples.py --update` and read the diff it prints before committing.
