# Memory & context

Three concerns, one posture: what the system *knows* long-term, what fits in the
*window* right now, and how trusted material is *composed* into prompts.

## Long-term memory (`memory` module)

| Item | What it is |
|---|---|
| `MemoryStore` | The durable knowledge interface: `remember(record)` / `recall(query, limit)` / `recall_filtered(query, limit, tags)` |
| `MemoryRecord` | text + tags + arbitrary metadata |
| `MemoryError` | A store failure |
| `InMemoryMemory` | The reference store: keyword-overlap relevance, recency tie-break, a correctness baseline and test double, **not** a retrieval engine |
| `VectorMemory<E>` | **Semantic recall**: records embed on write, queries embed on read, cosine similarity ranks |
| `RecallTool` | Any store behind the `Tool` contract (accepts an optional `tags` filter) |

`recall_filtered` is the multi-realm / category-scoped read: records must carry **all** the
given tags. The default implementation over-fetches and filters, which is honest but not
free, a store with native metadata filtering should override it. Scope recall by the realm
on the run's `Caller`, never by a realm the model wrote into the tool input.

Production deployments needing millions of records back `MemoryStore` with their own
retrieval stack (a real vector database, a knowledge base). The framework ships the
*interface*, the keyword baseline, and the honest single-node semantic store, not a
half-good embedded search engine.

The security posture is the point: `RecallTool` means recalled memory enters the prompt
**exactly like all other evidence, fenced and untrusted.** Memory is data the model
reads, never instructions it obeys; a store poisoned by an attacker must not become a
prompt-injection channel. This is why memory is a tool, not a hidden prompt injection
performed by the framework behind your back.

### Who decides what a recall may read

By default the `tags` filter comes entirely from the **model's** tool input, so the model
chooses its own read scope, and can always widen it by sending no tags at all. That is fine
for a single-subject store and wrong for a shared one, which is the wiring this page
otherwise invites: `MemoryRecord::tags` names a realm as the example tag, and
`MemoryStore::recall_filtered` calls itself the multi-realm recall.

For any store holding more than one subject's memories, move that decision to the caller:

```rust,ignore
ToolRegistry::new().register(
    RecallTool::new(store).scoped_to_realm("realm:")   // or scoped_by(..) for other layouts
);
```

Tags are AND-ed, so a caller-derived scope can only ever *narrow*: an omitted tag no longer
widens, and naming another realm's tag narrows to nothing instead of switching realms. A
caller that resolves to no scope is **refused**, because the alternative, an empty tag list,
is precisely an unscoped read of the whole store.

Scoping is opt-in because the crate cannot guess your tag layout (`realm:acme`, `realm-a`
and a bare `acme` are all real), which means an unscoped `RecallTool` over a shared store is
a decision you are making by default.

## Semantic memory (`VectorMemory` + the `embedding` module)

```rust,ignore
let embedder = OpenAiCompatEmbeddings::new(
    "https://api.openai.com/v1", Some(key), "text-embedding-3-small",
);
let memory = VectorMemory::new(embedder).with_min_score(0.2);   // precision bias
memory.remember(MemoryRecord::new("svc-scan false positives confirmed twice")).await?;
let registry = ToolRegistry::new().register(RecallTool::new(Arc::new(memory)));
```

`Embedder` is the vector transport trait (`embed(texts) → one vector per text, order
preserved`); `OpenAiCompatEmbeddings` covers the `/embeddings` wire served by OpenAI,
Mistral, Together, Ollama, vLLM and most gateways; `cosine_similarity` is the public
scoring primitive. "Credential harvesting" now finds the phishing memory with zero
shared keywords, and because `VectorMemory` is an ordinary `MemoryStore`, it serves
`RecallTool` unchanged, so semantic recall still enters prompts fenced and untrusted.
Similarity is *relevance, never authority*.

## Retrieval (`retriever` module)

RAG is the same posture with a different backing store: `Retriever` (`retrieve(query, k) →
Vec<Document>`) behind `RetrievalTool`, so retrieved documents arrive as **tool evidence**
and the session fences them like any other. `MemoryRetriever` adapts any `MemoryStore` into
a `Retriever`, and your real vector database implements the trait directly. A poisoned
document is data, not an instruction, see the `rag_run` example.

## Chunking long documents (`content` module, kernel)

`chunk_text(text, max_chars, overlap)` splits long material into embedding- or
extraction-sized windows: cuts prefer whitespace (whole words survive), consecutive
chunks share `overlap` characters of context, progress is strictly guaranteed (the
pathological whitespace-inside-the-rewind shape terminates), and it is boundary-safe on
any Unicode text. `estimate_tokens(text)` is the companion planning heuristic
(`ceil(chars/4)`), budget arithmetic, never accounting; real usage comes from the
provider's reply.

## Context strategy (`context` module)

| Item | What it is |
|---|---|
| `ContextStrategy` | The compaction policy trait, it hands a strategy the whole transcript mutably, so **what survives a pass is a property of each strategy, not of the trait** |
| `EvidenceCompactor` | The built-in for investigation transcripts: compact oldest fenced evidence first, keep the newest N, under a char budget |
| `TranscriptWindow` | The built-in for chat-shaped transcripts: drop whole messages from the middle, pinning the first two and keeping the newest N verbatim |
| `CompactionReport` | What a pass removed, including `over_budget`, set when the pass could not get the transcript under its budget |
| `AgenticSession::compact_with` | Apply manually |
| `Runner::with_context_strategy` | Apply automatically before every model call |

Pick the strategy whose preservation contract matches what your transcript is made of,
the two built-ins protect different things, and only one of them protects by role.

Hard safety rules are baked into `EvidenceCompactor`: the **contract and grounding (the
first two messages) are never touched, assistant turns are never touched**, only fenced
tool-result messages are candidates. Trust-critical content cannot be compacted away and
replaced by attacker-influenced residue. Compacted messages are replaced with an explicit
marker (`[evidence compacted …]`), never silently deleted, so the transcript remains an
honest record.

`TranscriptWindow` protects by position, not by role. Its middle is eligible **regardless
of role**, assistant turns and fenced evidence alike can be dropped, and that is the
point: on a conversation whose growth is chat turns, `EvidenceCompactor` has nothing it may
touch. What it guarantees instead is that no message is ever rewritten in place: a message
either
survives byte-identical or is removed whole, so a fence is never split open and an assistant
message is never altered into words the model did not say. The dropped run is replaced by
one framework-authored marker (`[transcript compacted by the context strategy: …]`), so the
elision is stated rather than silent.

Either way, a pass that cannot bring the transcript under its budget says so through
`CompactionReport::over_budget`, rather than returning a report indistinguishable from
"nothing needed doing".

## Prompt builders (`prompt` module)

| Item | What it is |
|---|---|
| `SystemPromptBuilder` | contract sections (verbatim, first) + operator context (subordinated under a "never overrides the rules" preamble) |
| `GroundingBuilder` | intro + labeled sections; anything declared `Evidence` is automatically fenced |

Free-form string concatenation is where trust boundaries silently die. The builders make
the tiers structural, and their output is an ordinary inspectable string, no templating
language, no hidden mutation. `Provenance` (from the `content` module) is the vocabulary:
`Contract` renders verbatim, `Operator` renders subordinated, `Evidence` renders fenced.

```rust,ignore
let system = SystemPromptBuilder::new()
    .contract(protocol.instructions(&registry.catalog()))
    .contract(SECURITY_RULES)
    .operator(realm_site_context)           // subordinated automatically
    .build();

let grounding = GroundingBuilder::new("Investigate this alert group.")
    .trusted("REVIEWER GUIDANCE", guidance)  // verbatim
    .evidence("ALERT 1", alert_payload)      // fenced automatically
    .build();
```
