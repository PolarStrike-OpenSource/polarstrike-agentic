<!-- description: Shorten a conversation that grows too long. -->
<!-- tags: polarstrike-agentic, API -->

# Context window

`polarstrike_agentic::context`

Ways to shorten a conversation that grows too long for the model.

[`EvidenceCompactor`](#evidencecompactor) fits runs with many tools. It removes old tool results and touches nothing else. [`TranscriptWindow`](#transcriptwindow) fits chats. It removes whole messages from the middle. If the conversation is still too long afterwards, the report says so.

| Name | What it is for |
| --- | --- |
| [`EvidenceCompactor`](#evidencecompactor) | Replaces the oldest tool results with a short note when the conversation is too long |
| [`TranscriptWindow`](#transcriptwindow) | Removes whole messages from the middle when the conversation is too long, the oldest first, and puts a note in their place |
| [`CompactionReport`](#compactionreport) | What was removed, and whether it was enough |
| [`ContextStrategy`](#contextstrategy) | A way to shorten a conversation |

## EvidenceCompactor

Replaces the oldest tool results with a short note when the conversation is too long.

Instructions, the question and the replies of the model are never removed. If there are no tool results, it can do nothing. Use [`TranscriptWindow`](#transcriptwindow) for a chat.

| Field | Type | What it holds |
| --- | --- | --- |
| `char_budget` | `usize` | How many characters the conversation may have. Default: 60,000. |
| `keep_recent` | `usize` | How many of the newest tool results always stay. Default: 2. |
| `evidence_prefix` | `String` | The start of the marker by which a tool result is recognized. |

### for_fence

```rust,ignore
pub fn for_fence(fence: &crate::content::Fence) -> EvidenceCompactor
```

Creates one for your own markers. Use it whenever you change the fence of the tool results.

### with_char_budget

```rust,ignore
pub fn with_char_budget(self, chars: usize) -> EvidenceCompactor
```

Sets how many characters the conversation may have.

### with_keep_recent

```rust,ignore
pub fn with_keep_recent(self, messages: usize) -> EvidenceCompactor
```

Sets how many of the newest tool results always stay.

## TranscriptWindow

Removes whole messages from the middle when the conversation is too long, the oldest first, and puts a note in their place.

The first two messages and the newest ones always stay. Messages are never changed, only removed.

```rust,ignore
use polarstrike_agentic::context::{ContextStrategy, TranscriptWindow};
use polarstrike_agentic::message::Message;

let mut transcript = vec![
    Message::system("You are a support assistant."),
    Message::user("Account context: premium plan."),
];
for turn in 0..10 {
    transcript.push(Message::user(format!("question {turn}: {}", "x".repeat(40))));
    transcript.push(Message::assistant(format!("answer {turn}: {}", "y".repeat(40))));
}

let window = TranscriptWindow::default()
    .with_char_budget(600)
    .with_keep_recent(4);
let report = window.compact(&mut transcript);

assert!(report.messages_compacted > 0 && !report.over_budget);
// The instructions, the first question and the newest messages are unchanged.
assert_eq!(transcript[0].content, "You are a support assistant.");
assert!(transcript[transcript.len() - 1].content.starts_with("answer 9:"));
```

| Field | Type | What it holds |
| --- | --- | --- |
| `char_budget` | `usize` | How many characters the conversation may have. Default: 60,000. |
| `keep_recent` | `usize` | How many of the newest messages always stay. Default: 8. |

### with_char_budget

```rust,ignore
pub fn with_char_budget(self, chars: usize) -> TranscriptWindow
```

Sets how many characters the conversation may have.

### with_keep_recent

```rust,ignore
pub fn with_keep_recent(self, messages: usize) -> TranscriptWindow
```

Sets how many of the newest messages always stay.

## CompactionReport

What was removed, and whether it was enough.

| Field | Type | What it holds |
| --- | --- | --- |
| `chars_removed` | `usize` | How many characters were removed, less the note that took their place. |
| `messages_compacted` | `usize` | How many messages were removed or replaced by a note. |
| `over_budget` | `bool` | Whether the conversation is still longer than you wanted. The model may refuse it. |
| `unrecognized_fence` | `bool` | Whether the strategy found no tool results at all because it looks for other markers than the session uses. Create it with [`EvidenceCompactor::for_fence`](#for_fence) to correct that. |

## ContextStrategy

A way to shorten a conversation. Write your own if the two in this crate do not fit, and say what it never removes.

### compact

```rust,ignore
fn compact(&self, transcript: &mut Vec<Message>) -> CompactionReport
```

Shortens the conversation if it is too long. Set [`CompactionReport::over_budget`](#compactionreport) if it still is.

You have to write it yourself.

### evidence_prefix

```rust,ignore
fn evidence_prefix(&self) -> Option<&str>
```

Returns the start of the marker by which the strategy recognizes tool results. Return `None`, the default, if it does not look at the content.

It has a default, so you can leave it out.

## Next steps

* [Hold a conversation](../../data/conversations.md)
