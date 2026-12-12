<!-- description: Let a model search in your documents. -->
<!-- tags: polarstrike-agentic, API -->

# Retrieval

`polarstrike_agentic::retriever`

Search in your documents, so that a model can answer from them.

A [`RetrievalTool`](#retrievaltool) lets the model search. The documents it finds are put inside a fence, because a document can contain text that came from a stranger.

| Name | What it is for |
| --- | --- |
| [`Retriever`](#retriever) | A search over your documents |
| [`RetrievalTool`](#retrievaltool) | A tool with which the model searches your documents |
| [`Document`](#document) | A document, or a piece of one |
| [`RetrievalFilter`](#retrievalfilter) | Which documents a search may return |
| [`MemoryRetriever`](#memoryretriever) | Searches in a [`MemoryStore`](notes-and-recall.md#memorystore) as if its notes were documents |
| [`RetrieverError`](#retrievererror) | A search failed |

## Retriever

A search over your documents. Implement it over your index or database.

### retrieve

```rust,ignore
async fn retrieve(&self, query: &str, k: usize) -> Result<Vec<Document>, RetrieverError>
```

Returns at most `k` documents that fit the question, the best first.

**Errors.** Returns a [`RetrieverError`](#retrievererror) if the search fails.

You have to write it yourself.

### retrieve_filtered

```rust,ignore
async fn retrieve_filtered(
    &self,
    query: &str,
    k: usize,
    filter: &RetrievalFilter,
) -> Result<Vec<Document>, RetrieverError>
```

Does the same, but only for documents that pass the filter.

The default refuses every call. A search that ignored the filter would show one customer the documents of another, so write this yourself if your index can filter.

**Errors.** Returns a [`RetrieverError`](#retrievererror) if the search fails, and always if you did not write your own.

It has a default, so you can leave it out.

## RetrievalTool

A tool with which the model searches your documents. Its name is `retrieve`.

Without more, it searches everything. If several customers share an index, call [`scoped_by_realm`](#scoped_by_realm).

### new

```rust,ignore
pub fn new(retriever: R) -> RetrievalTool<R>
```

Creates the tool.

### with_identity

```rust,ignore
pub fn with_identity(self, name: impl Into<String>, catalog: impl Into<String>) -> RetrievalTool<R>
```

Changes the name and the description for the model.

### scoped_by_realm

```rust,ignore
pub fn scoped_by_realm(self) -> RetrievalTool<R>
```

Restricts every search to documents that have the realm of the [`Caller`](tools.md#caller) as a label.

Your documents need the exact realm as a label. A run without a realm is refused, and so is a [`Retriever`](#retriever) that cannot filter.

## Document

A document, or a piece of one.

| Field | Type | What it holds |
| --- | --- | --- |
| `id` | `String` | A name or address for citing it. |
| `text` | `String` | The text the model reads. Split long documents with `chunk_text`. |
| `score` | `f32` | How well it fits the question. It is 0 if your search gives no score. |
| `metadata` | `Value` | Anything else you want to keep with it. |

### new

```rust,ignore
pub fn new(id: impl Into<String>, text: impl Into<String>) -> Document
```

Creates a document with an id and a text.

## RetrievalFilter

Which documents a search may return.

| Field | Type | What it holds |
| --- | --- | --- |
| `tags` | `Vec<String>` | The labels a document needs. It has to have all of them. |

### requiring_tags

```rust,ignore
pub fn requiring_tags(tags: impl IntoIterator<Item = impl Into<String>>) -> RetrievalFilter
```

Creates a filter for documents with all these labels.

## MemoryRetriever

Searches in a [`MemoryStore`](notes-and-recall.md#memorystore) as if its notes were documents.

### new

```rust,ignore
pub fn new(store: Arc<dyn MemoryStore>) -> MemoryRetriever
```

Creates a search over a store.

## RetrieverError

A search failed.

### msg

```rust,ignore
pub fn msg(message: impl Into<String>) -> RetrieverError
```

Creates an error with a message.

### message

```rust,ignore
pub fn message(&self) -> &str
```

Returns the message.

## Next steps

* [Answer from your documents](../../data/retrieval.md)
