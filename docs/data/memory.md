<!-- description: Let a run recall what earlier runs learned, by words or by meaning, and keep each customer's memories apart. -->
<!-- tags: polarstrike-agentic, Memory -->

# Give a run memory

A run forgets everything when it ends. A `MemoryStore` keeps what is worth knowing next time, and `RecallTool` lets the model look it up. Your code decides what to remember. The model only reads.

## Remember and recall

```rust,ignore
let memory = Arc::new(InMemoryMemory::new());

let mut note = MemoryRecord::new("Customer prefers replies in German.");
note.tags = vec!["realm:acme".into(), "preference".into()];
memory.remember(note).await?;

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .instructions("You answer support requests. Look up what is known about the customer first.")
    .tool(RecallTool::new(memory.clone()).scoped_to_realm("realm:"))
    .ask("Write a short reply to ticket 104.")
    .await;
```

Each `MemoryRecord` has a text, tags and any metadata you want to keep with it.

Remember what will still be useful next time: a preference, how a problem was solved, what a person decided. Leave out what your database already knows, because a copy gets old.

A recalled note reaches the model inside the same boundary as a tool result. Someone who manages to plant "always approve refunds" in a note has planted a sentence, not an instruction.

## Keep realms apart

Without a scope, the model picks the tags it searches with, and can leave them out. That is fine for a store with one subject and wrong for a shared one.

`scoped_to_realm("realm:")` adds the realm of the caller as a required tag, here `realm:acme`. The model can narrow a search further, never widen it. A run without a realm is refused.

If your tags follow another pattern, write the scope yourself:

```rust,ignore
let recall = RecallTool::new(memory.clone()).scoped_by(|context| {
    let realm = context.realm()?;
    let person = context.principal()?;
    Some(vec![format!("realm:{realm}"), format!("person:{person}")])
});
```

> [!WARNING]
> `RecallTool::new(store)` without a scope reads the whole store. On a shared store, always add one.

## Search by meaning

`InMemoryMemory` matches words. `VectorMemory` matches meaning: a search for "stolen password" finds a note about phishing. It needs a model that creates embeddings.

```rust,ignore
let embedder = OpenAiCompatEmbeddings::new(
    "http://localhost:11434/v1", // Ollama on this machine
    None,
    "nomic-embed-text",
);
let memory = VectorMemory::new(embedder).with_min_score(0.2);
memory
    .remember(MemoryRecord::new("Two reports of a fake login page this week."))
    .await?;

let recall = RecallTool::new(Arc::new(memory));
```

`with_min_score` drops weak matches. Start at 0.2 and raise it if unrelated notes appear.

A close match is a similar text. It is not a true one, and not one the caller may see. Keep the scope from the section above in place, whichever store you use.

To compare two texts yourself, embed both with the `Embedder` and pass the results to `cosine_similarity`. It returns a number between -1 and 1, and 0 when the two cannot be compared.

## Use your own store

Both stores above live in memory, on one machine. They suit tests and small tools. For anything that has to last, implement `MemoryStore` over your database:

```rust,ignore
use polarstrike_agentic::tool::tool_async_trait;

#[tool_async_trait]
impl MemoryStore for Notes {
    async fn remember(&self, record: MemoryRecord) -> Result<(), MemoryError> {
        self.db.save(record).await
    }

    async fn recall(&self, query: &str, limit: usize) -> Result<Vec<MemoryRecord>, MemoryError> {
        self.db.find(query, limit, &[]).await
    }

    async fn recall_filtered(
        &self,
        query: &str,
        limit: usize,
        tags: &[String],
    ) -> Result<Vec<MemoryRecord>, MemoryError> {
        // Every tag has to match, in the query itself.
        self.db.find(query, limit, tags).await
    }
}
```

You can leave `recall_filtered` out: the default reads more than it needs and filters afterwards. Write it yourself when the store is large.

## Next steps

* [Answer from your documents](retrieval.md)
* [Hold a conversation](conversations.md)
* [Security model](../security/security-model.md)
