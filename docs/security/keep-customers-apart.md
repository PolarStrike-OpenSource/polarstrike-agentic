<!-- description: Serve many customers from one application without one ever reading, changing or paying for another. -->
<!-- tags: polarstrike-agentic, Security -->

# Keep customers apart

One service usually answers for many customers. The risk is simple: the model asks for "the latest invoices", and nothing in the request says whose. If the model decides which customer to search for, a fooled model can choose the wrong one.

The rule of this page fits in one line: **who the run works for comes from your code, never from the model.**

## Name the customer once

The `Caller` carries the customer as its realm. Set it from the login you already checked, and it travels into every tool call of the run.

> [!NOTE]
> A realm is any boundary you draw between groups of data: a customer, a workspace, a department. The framework only compares the name.

This program asks the same question for two customers. The model writes the same search both times, and even tries to ask for someone else's notes.

**src/main.rs**

```rust
use std::sync::{Arc, Mutex};

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;

#[tokio::main]
async fn main() -> Result<(), MemoryError> {
    let memory = Arc::new(InMemoryMemory::new());
    for (realm, text) in [
        ("acme", "Acme pays its invoices by bank transfer."),
        ("globex", "Globex has three unpaid invoices."),
    ] {
        let mut note = MemoryRecord::new(text);
        note.tags = vec![format!("realm:{realm}")];
        memory.remember(note).await?;
    }

    let callers = [
        Caller::new("question-1").with_realm("acme"),
        Caller::new("question-2").with_realm("globex"),
        Caller::new("question-3"), // nobody set the realm
    ];
    for caller in callers {
        // The same replies for everyone. The second search names another customer's tag.
        let provider = Scripted(Mutex::new(vec![
            r#"{"action":"tool","tool":"recall_memory","input":{"query":"invoices"}}"#,
            r#"{"action":"tool","tool":"recall_memory","input":{"query":"invoices","tags":["realm:globex"]}}"#,
            r#"{"action":"conclude","answer":"Done."}"#,
        ]));
        let recorder = InMemoryRecorder::new();

        AgenticBuilder::text(
            &provider,
            ChatParams::new("demo-model"),
            RunContext::new(&caller, &recorder),
        )
        .instructions("You answer questions about invoices.")
        .tool(RecallTool::new(memory.clone()).scoped_to_realm("realm:"))
        .ask("How do we handle invoices?")
        .await;

        println!("{}:", caller.realm().unwrap_or("no realm"));
        for step in recorder.steps().iter().filter(|step| step.kind == StepKind::Invoke) {
            let found = step.evidence.as_ref().and_then(|e| e["items"].as_array());
            match found {
                Some(items) if items.is_empty() => println!("  found nothing"),
                Some(items) => println!("  found {}", items[0]["text"]),
                None => println!("  refused"),
            }
        }
    }
    Ok(())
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
acme:
  found "Acme pays its invoices by bank transfer."
  found nothing
globex:
  found "Globex has three unpaid invoices."
  found "Globex has three unpaid invoices."
no realm:
  refused
  refused
```

Acme asked for Globex's notes and found nothing. The run without a customer was refused, because the other choice would be to show it everything.

## Set it in every place data is read

Each of these is safe once you add the part in the middle column. Without it, the model sees the whole store.

| Where the data is | Add | What your data needs |
| --- | --- | --- |
| [Memories](../data/memory.md) | `.scoped_to_realm("realm:")` on `RecallTool` | A tag such as `realm:acme` on each memory |
| [Documents](../data/retrieval.md) | `.scoped_by_realm()` on `RetrievalTool` | A tag that is exactly the realm, such as `acme` |
| Your own tools | Read `invocation.realm()` inside the tool | Nothing |
| [Spending](../running/spending.md) | A limit for each realm in your `SpendLedger` | Nothing |
| [Workflows](../workflows/limit-and-record-a-workflow.md) | `with_caller` on the runner, and the same caller on each step | Nothing |

> [!WARNING]
> Memories and documents expect different tags. `scoped_to_realm("realm:")` looks for `realm:acme`. `scoped_by_realm()` looks for `acme`. A wrong tag is safe, because it finds nothing, but it looks like an empty store.

## Read the customer inside your own tools

Your function receives the model's input and an `invocation`. Only the second one can be trusted.

**The realm comes from the invocation**

```rust,ignore
#[derive(Deserialize)]
struct InvoiceQuery {
    number: String,
}

let invoice = TypedTool::from_handler(
    "read_invoice",
    "read_invoice {\"number\": \"<number>\"} returns one invoice",
    |query: InvoiceQuery, invocation| async move {
        let realm = invocation
            .realm()
            .ok_or_else(|| ToolError::msg("this run is not tied to a customer"))?
            .to_string();
        // SELECT ... WHERE realm = $1 AND number = $2
        Ok(json!({ "realm": realm, "number": query.number }))
    },
);
```

Never add the customer to the tool's input, not even to check it. A field the model fills in is a field an attacker can fill in.

## What stays your job

* **The tags.** The framework filters by the tags you stored. A memory saved with the wrong tag belongs to the wrong customer.
* **Filtering in the query.** If your own `MemoryStore` leaves out `recall_filtered`, the default reads four times the limit and drops what does not match. Nothing leaks, but with many customers it can miss memories. Filter inside your database.
* **One run, one customer.** A run has one `Caller`. If you keep a conversation open, do not reuse it for another customer, because the transcript stays.
* **Different customers with the same run id.** Repeats are tracked by run id. Give every run its own, for example by putting the customer in it.

## Next steps

* [Give a run memory](../data/memory.md)
* [Answer from your documents](../data/retrieval.md)
* [Control spending](../running/spending.md)
