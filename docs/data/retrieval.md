<!-- description: Let a run search your documents and answer from what it finds, with citations and without mixing customers. -->
<!-- tags: polarstrike-agentic, Retrieval -->

# Answer from your documents

Retrieval means the run searches your documents first and answers from what it found. You implement one trait over the search you already have, and the framework hands the results to the model as untrusted content.

## Connect your search

A `Retriever` takes a query and a number, and returns that many documents.

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use polarstrike_agentic::tool::tool_async_trait;

/// Two pages of a handbook. Your search engine or vector store goes here.
struct Handbook;

const PAGES: [(&str, &str); 2] = [
    ("refunds", "Refunds are possible within 30 days of delivery."),
    ("shipping", "Orders ship within two working days."),
];

#[tool_async_trait]
impl Retriever for Handbook {
    async fn retrieve(&self, query: &str, k: usize) -> Result<Vec<Document>, RetrieverError> {
        let query = query.to_lowercase();
        Ok(PAGES
            .iter()
            .filter(|(_, text)| query.split(' ').any(|word| text.to_lowercase().contains(word)))
            .take(k)
            .map(|(id, text)| Document::new(*id, *text))
            .collect())
    }
}

#[tokio::main]
async fn main() {
    let provider = Scripted(Mutex::new(vec![
        r#"{"action":"tool","tool":"retrieve","input":{"query":"refunds"}}"#,
        r#"{"action":"conclude","answer":"You can return it within 30 days of delivery [refunds]."}"#,
    ]));
    let caller = Caller::new("handbook-1");
    let recorder = InMemoryRecorder::new();

    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("demo-model"),
        RunContext::new(&caller, &recorder),
    )
    .instructions("Answer from the handbook only. Put the id of the page you used in brackets.")
    .tool(RetrievalTool::new(Handbook))
    .ask("How long do I have to return a lamp?")
    .await;

    println!("{}", outcome.output().map_or("no answer", String::as_str));

    // What the run really read, taken from the record and not from the answer.
    for step in recorder.steps().iter().filter(|step| step.kind == StepKind::Invoke) {
        if let Some(found) = &step.evidence {
            println!("read: {}", found["items"][0]["id"]);
        }
    }
}

struct Scripted(Mutex<Vec<&'static str>>);

#[provider_async_trait]
impl Provider for Scripted {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut replies = self.0.lock().expect("the list is only read here");
        if replies.is_empty() {
            return Err(ProviderError::Transport("no reply left".into()));
        }
        Ok(ChatReply::new(replies.remove(0)).with_usage(40, 20))
    }
}
```

**Output**

```text
You can return it within 30 days of delivery [refunds].
read: "refunds"
```

Return your own ids: an address or the key of a passage. They are what a citation points to. Check a citation against the record, as the last lines do, because the model can also write an id it never read.

## Tell the model what it is searching

The tool is called `retrieve` by default. Give it a name and a line of its own when a run has more than one:

```rust,ignore
let handbook = RetrievalTool::new(Handbook).with_identity(
    "search_handbook",
    "search_handbook {\"query\": \"<words>\"} searches the staff handbook",
);
```

## Check what the documents say to the model

A document can contain a sentence written for the model. It arrives fenced, like every tool result. To know that it was there, let the run scan what it reads:

```rust,ignore
let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .instructions("Answer from the handbook only.")
    .tool(RetrievalTool::new(corpus))
    .with_evidence_scanner(MarkerScanner::for_untrusted_input())
    .ask("How long do I have to return a lamp?")
    .await;
```

A hit is written to the record as a note. It does not block the document, because then anyone who can write into one could take it away from you. See [Protect a run from hostile content](../security/hostile-content.md).

## Use a memory as the source

You have notes in a [memory store](memory.md) and want to search them like documents. `MemoryRetriever` turns one into the other:

```rust,ignore
let search = RetrievalTool::new(MemoryRetriever::new(memory.clone()));
```

## Split long documents

Store passages, not whole files. `chunk_text_indexed` cuts a text into overlapping pieces and tells you where each one came from, so a citation can point at the exact place:

```rust,ignore
use polarstrike_agentic::content::chunk_text_indexed;

for passage in chunk_text_indexed(&page, 1_200, 150) {
    let id = format!("handbook.md#{}-{}", passage.start, passage.end);
    index.add(Document::new(id, passage.text));
}
```

Sizes and positions are counted in characters.

Start with pieces of 1,000 to 1,500 characters and an overlap of about a tenth. Smaller pieces find the right place more exactly, larger ones keep more of the context. Measure the difference with [your own questions](../operate/evaluation.md) before you settle.

How many pieces come back is up to the model, between 1 and 20. Without a wish it is 4.

## Keep customers apart

When one index holds the documents of several customers, limit each search to the realm of the caller:

```rust,ignore
let search = RetrievalTool::new(corpus).scoped_by_realm();
```

The tool then calls `retrieve_filtered` with the realm of the run as a required tag. Implement it in your retriever, and apply the tags while selecting:

**A retriever that honors the filter**

```rust,ignore
use polarstrike_agentic::tool::tool_async_trait;

#[tool_async_trait]
impl Retriever for Corpus {
    async fn retrieve(&self, query: &str, k: usize) -> Result<Vec<Document>, RetrieverError> {
        self.search(query, k, &[]).await
    }

    async fn retrieve_filtered(
        &self,
        query: &str,
        k: usize,
        filter: &RetrievalFilter,
    ) -> Result<Vec<Document>, RetrieverError> {
        // Every tag has to match. Your store filters, not a loop over its answer.
        self.search(query, k, &filter.tags).await
    }
}
```

A retriever without `retrieve_filtered` refuses a limited search, and so does a run whose caller has no realm. You get an error, never another customer's document.

## Next steps

* [Give a run memory](memory.md)
* [Protect a run from hostile content](../security/hostile-content.md)
* [Build tools](../tools/tools.md)
