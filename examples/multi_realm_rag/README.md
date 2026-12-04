# `multi_realm_rag`

Multi-realm RAG for a SaaS product: one shared index, and a realm's question can only ever
retrieve that realm's own documents, with every retrieved passage citable back to the exact
character range of the file it was cut from.

```sh
cargo run --features "client" --example multi_realm_rag
```

OFFLINE, runs with no network, no keys, no local models.

## What this is for

You are answering support questions from one index that holds every customer's documents, and
Acme must never see a passage from Globex's policy file. Separate deployments per realm would
solve it and cost you the product; so the documents share a store and the isolation has to be
enforced at retrieval time. On top of that, the answer has to be checkable: when it says the
refund window is 30 days, someone must be able to point at the file and the character range
that says so.

## What goes wrong without it

The tempting design is to let the model pass the realm in the tool input,
`{"query": "refund window", "realm": "acme"}`, because it reads naturally and it works in
every test you write. It is a hole. The model is downstream of content you do not control, and
a model that can write its own scope has been handed the authorisation decision. Nothing in
this example reads a realm from tool input.

The second failure is quieter and worse. A retrieval backend that cannot filter, wired behind
a tool that *says* it scopes by realm, will happily answer the unfiltered query, and the
call site believes isolation is in force. `Retriever::retrieve_filtered`'s default
implementation exists precisely to make that impossible (`src/retriever.rs`):

```rust
async fn retrieve_filtered(&self, query: &str, k: usize, filter: &RetrievalFilter)
    -> Result<Vec<Document>, RetrieverError> {
    let _ = (query, k, filter);
    Err(RetrieverError::msg("filtering unsupported by this retriever"))
}
```

The third is post-hoc trimming: retrieve everything, then drop the rows that belong to someone
else. The comment in `ranked` states why that is not the same thing, *"a post-hoc trim has
already read the other realm's rows."* The restriction is applied while selecting.

## Reading the output

Ingest puts both realms in one store and gives every passage an id that doubles as a
citation:

```
  acme    support-policy.md  3 passage(s)
  globex  support-policy.md  2 passage(s)
  a passage id IS the citation: acme/support-policy.md#chars=0-116
```

The citation block is the checkable half. The quoted text was rebuilt from the source file
using the offsets, not copied from the model's prose:

```
  citation    : acme/support-policy.md chars [0, 116)
                "Acme Robotics support policy. Refunds are accepted within 30 days of the invoice date, no questions asked. A refund"
                offsets reproduce the indexed passage: true
```

`true` is the line a reader skims past. It says the character range in the id and the text that
was actually indexed agree, so a citation resolves back to a span rather than to a
plausible-looking id.

Be precise about what that checks, though, because it is easy to read as more. `SOURCES` is a
`const` with both document bodies inlined in `main.rs`; nothing is read from disk anywhere in
this example, and `support-policy.md` is a label on a struct field rather than a filename.
`cite` rebuilds the quotation from the same constant the chunker cut the passage out of, so
this is a round trip of the offsets against the chunker's own output, inside one process. It
shows the offsets are coherent. It is not evidence that a stored document says what an id
claims, point `cite` at your real document store and it becomes that.

The last section drops the model entirely and dispatches the tool by hand: five calls across
four configurations, since the two realms exercise the same scoped tool.

```
  caller acme         : 2 passage(s) from [acme]
  caller globex       : 2 passage(s) from [globex]
  run with no realm  : REFUSED, this retrieval tool is realm-scoped but the run carries no realm
  index cannot filter : REFUSED, retriever failure: filtering unsupported by this retriever
  same tool UNSCOPED  : 4 passage(s) from [acme, globex]   <- what .scoped_by_realm() overrides
```

Same query, same corpus, same registry wiring, only the caller and the `.scoped_by_realm()`
call differ. The last line is the negative control: without it, an `acme` caller gets all four
passages, both realms'. It is printed rather than described so the mistake is recognisable in
a code review.

**What is asserted, and what is only printed.** The isolation and fail-closed claims carry
`assert!`/`assert_ne!` at the end of `main.rs`: that the two realms get different answers,
that neither answer carries the other's material, that both fail-closed paths refuse *and*
serve no passages, and that the unscoped tool visibly differs. The citation check
(`offsets reproduce the indexed passage`) and the audit-trail check
(`globex markers in acme's audit trail: none`) are **printed only**. They will not fail the
run if they stop being true, and the recorded output is what catches that.

## How it works

The realm lives on the `Caller`, which the consumer builds from the session that made the
request:

```rust
let caller = Caller::new("run-acme-1").with_realm("acme");
```

```rust
.tool(RetrievalTool::new(RealmCorpus::ingest(&SOURCES)).scoped_by_realm())
```

Those two lines are the whole guarantee. `Runner` dispatches every tool with
`self.context.caller()` (`src/runner.rs`), and `RetrievalTool::invoke` reads
`context.realm()` and turns it into a required tag (`src/retriever.rs`). The model's input
JSON is never consulted for scope, and a scoped tool on a run with no realm refuses.

The filter is applied during selection, not afterwards:

```rust
.filter(|passage| {
    required_tags
        .iter()
        .all(|tag| passage.tags.iter().any(|owned| owned == tag))
})
```

`LegacyIndex` is the interesting omission, it implements `retrieve` and **not**
`retrieve_filtered`, which is exactly the shape of a search index that predates the product
growing realms:

```rust
#[tool_async_trait]
impl Retriever for LegacyIndex {
    async fn retrieve(&self, _query: &str, k: usize) -> Result<Vec<Document>, RetrieverError> {
        Ok(self.0.iter().take(k).cloned().collect())
    }
}
```

Behind `.scoped_by_realm()` it produces the `filtering unsupported by this retriever`
refusal above. Nothing had to be written to make that happen; not writing the method is what
made it happen.

Citations come from `chunk_text_indexed`, which returns each chunk's `[start, end)` character
range alongside its text, and `cite` rebuilds the quotation from the source file by those
offsets rather than trusting the indexed copy:

```rust
let quoted: String = source
    .body
    .chars()
    .skip(passage.start)
    .take(passage.end - passage.start)
    .collect();
```

The ids the run actually retrieved are read out of the durable step records, not out of the
model's answer, `retrieved_ids` walks `StepKind::Invoke` steps and pulls `evidence.items[].id`.

## What this does NOT do

The index is a `Vec` of passages ranked by how many query words each one contains. That is
deliberate, it makes the output identical on every machine, but it is keyword overlap, not
retrieval. A real store ranks by vector similarity, and the scoping wiring above is unchanged
by that swap.

Tags are the only scoping dimension, and the realm id is the only tag. `RetrievalFilter` is
conjunctive exact-match over tags, so classification levels or product areas would ride in the
same `tags` vector; anything richer than tag equality is not expressible here.

`.scoped_by_realm()` binds two namespaces the framework cannot conflate for you: it only
isolates a corpus whose documents are tagged with the literal realm id. Tagging is the
consumer's job, and a document ingested without its realm tag is invisible to its owner rather
than visible to everyone, but a document tagged with the *wrong* realm is served to the wrong
customer, and nothing here checks that.

The model is scripted. Its answer was fixed before the retrieval ran, so this example shows
which passages reached the model, never how a real one used them.

Both audit checks run inside one process against an `InMemoryRecorder`. A real deployment
persists step records and needs the same "did anything from another realm appear" question
answered against durable storage.

The default `tool_result_cap_bytes` is 2,000, and these passages are ~120 characters each. With
real documents the retrieval result is replaced by a `{"truncated": true, …}` marker, which
carries no `items` array, so the citation loop in this example would print nothing. Size your
`Bounds` and your chunks together.

## See also

- `rag_run`, the same `RetrievalTool`, deliberately unscoped, over a corpus every caller may
  read; the simpler shape to start from.
- [`docs/use-cases.md`](../../docs/use-cases.md), the "Multi-realm RAG" section, which states
  what you still own (the vector store) alongside what the crate enforces.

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
