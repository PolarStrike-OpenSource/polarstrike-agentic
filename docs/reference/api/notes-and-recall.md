<!-- description: Notes that a run leaves for later runs. -->
<!-- tags: polarstrike-agentic, API -->

# Memory

`polarstrike_agentic::memory`

Notes that a run can leave for later runs.

A [`RecallTool`](#recalltool) lets the model search them. What it finds is treated like any other tool result: it is put inside a fence, because a note can contain text that came from a stranger.

| Name | What it is for |
| --- | --- |
| [`MemoryStore`](#memorystore) | A place for notes |
| [`RecallTool`](#recalltool) | A tool with which the model searches the notes |
| [`MemoryRecord`](#memoryrecord) | One note |
| [`InMemoryMemory`](#inmemorymemory) | Notes in memory that are found by common words |
| [`VectorMemory`](#vectormemory) | Notes in memory that are found by meaning |
| [`MemoryError`](#memoryerror) | A note could not be stored or found |

## MemoryStore

A place for notes. Implement it over your database.

### remember

```rust,ignore
async fn remember(&self, record: MemoryRecord) -> Result<(), MemoryError>
```

Stores a note.

You have to write it yourself.

### recall

```rust,ignore
async fn recall(&self, query: &str, limit: usize) -> Result<Vec<MemoryRecord>, MemoryError>
```

Returns at most `limit` notes that fit the question, the best first.

You have to write it yourself.

### recall_filtered

```rust,ignore
async fn recall_filtered(
    &self,
    query: &str,
    limit: usize,
    tags: &[String],
) -> Result<Vec<MemoryRecord>, MemoryError>
```

Does the same, but only for notes that have all the labels in `tags`.

By default it searches everything and filters afterwards, so it can return fewer notes than there are. If your database can filter, write your own.

**Errors.** Returns the errors of [`recall`](#recall).

It has a default, so you can leave it out.

## RecallTool

A tool with which the model searches the notes. Its name is `recall_memory`.

Without more, the model decides which labels it searches, so it can read every note. If several customers share a store, call [`scoped_to_realm`](#scoped_to_realm) or [`scoped_by`](#scoped_by).

### new

```rust,ignore
pub fn new(store: Arc<dyn MemoryStore>) -> RecallTool
```

Creates the tool.

### with_identity

```rust,ignore
pub fn with_identity(self, name: impl Into<String>, catalog: impl Into<String>) -> RecallTool
```

Changes the name and the description for the model.

### scoped_by

```rust,ignore
pub fn scoped_by(
    self,
    scope: impl Fn(&ToolContext<'_>) -> Option<Vec<String>> + Send + Sync + 'static,
) -> RecallTool
```

Restricts every search to labels that your code chooses for the caller. The model can narrow the search further, never widen it.

If your function returns `None`, the search is refused.

### scoped_to_realm

```rust,ignore
pub fn scoped_to_realm(self, prefix: impl Into<String>) -> RecallTool
```

Restricts every search to the notes of the customer the run acts for. The label is `prefix` followed by the realm of the [`Caller`](tools.md#caller). A run without a realm is refused.

```rust,ignore
use std::sync::Arc;
use polarstrike_agentic::memory::{InMemoryMemory, RecallTool};

let store = Arc::new(InMemoryMemory::new());
let tool = RecallTool::new(store).scoped_to_realm("realm:");
assert!(format!("{tool:?}").contains("caller_scoped: true"));
```

## MemoryRecord

One note.

| Field | Type | What it holds |
| --- | --- | --- |
| `text` | `String` | The text of the note. |
| `tags` | `Vec<String>` | Labels for filtering, such as `realm:acme`. |
| `metadata` | `Value` | Anything else you want to keep with it. |

### new

```rust,ignore
pub fn new(text: impl Into<String>) -> MemoryRecord
```

Creates a note without labels.

## InMemoryMemory

Notes in memory that are found by common words. Good for tests.

### new

```rust,ignore
pub fn new() -> InMemoryMemory
```

Creates an empty store.

## VectorMemory

Notes in memory that are found by meaning. "Stolen password" finds a note about phishing, even if no word is the same.

Everything stays in this process. For many notes, or notes that have to survive a restart, implement [`MemoryStore`](#memorystore) over a database.

### new

```rust,ignore
pub fn new(embedder: E) -> VectorMemory<E>
```

Creates an empty store that uses this embedding model.

### with_min_score

```rust,ignore
pub fn with_min_score(self, min_score: f32) -> VectorMemory<E>
```

Leaves out notes that fit less than this, between 0 and 1. The default is 0.

## MemoryError

A note could not be stored or found.

### msg

```rust,ignore
pub fn msg(message: impl Into<String>) -> MemoryError
```

Creates an error with a message.

### message

```rust,ignore
pub fn message(&self) -> &str
```

Returns the message.

## Next steps

* [Give a run memory](../../data/memory.md)
