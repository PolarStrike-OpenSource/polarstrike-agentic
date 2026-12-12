<!-- description: The messages of a conversation, with images and documents. -->
<!-- tags: polarstrike-agentic, API -->

# Messages and attachments

`polarstrike_agentic::message`

The messages of a conversation, with the images and documents they can carry.

| Name | What it is for |
| --- | --- |
| [`Message`](#message) | One message of a conversation |
| [`Attachment`](#attachment) | An image or a document that goes with a message |
| [`Role`](#role) | Who wrote a message |
| [`AttachmentSource`](#attachmentsource) | Where the content of an attachment comes from |

## Message

One message of a conversation. Create it with [`system`](#system), [`user`](#user) or [`assistant`](#assistant).

```rust,ignore
use polarstrike_agentic::message::{Message, Role};

let transcript = [
    Message::system("You are a concise analyst."),
    Message::user("Summarize the alert."),
    Message::assistant("A failed login burst from one address."),
];
assert_eq!(transcript[1].role, Role::User);
assert!(transcript.iter().all(|message| message.attachments.is_empty()));
```

| Field | Type | What it holds |
| --- | --- | --- |
| `role` | `Role` | Who wrote it. |
| `content` | `String` | The text. |
| `attachments` | `Vec<Attachment>` | The images and documents that go with it. |

### with_attachment

```rust,ignore
pub fn with_attachment(self, attachment: Attachment) -> Message
```

Adds an image or a document.

Add it to a message of the user. Providers of this crate refuse attachments in a system message, because nothing that cannot be checked belongs there.

### system

```rust,ignore
pub fn system(content: impl Into<String>) -> Message
```

Creates a message with your instructions.

### user

```rust,ignore
pub fn user(content: impl Into<String>) -> Message
```

Creates a message of the user.

### assistant

```rust,ignore
pub fn assistant(content: impl Into<String>) -> Message
```

Creates a message of the model, for example to continue an earlier conversation.

## Attachment

An image or a document that goes with a message.

It cannot be put inside a fence and cannot be scanned. Text in an image can contain instructions for the model, and nothing in this crate will notice. Give a run that reads attachments from strangers no tools that change something.

| Field | Type | What it holds |
| --- | --- | --- |
| `media_type` | `String` | The type of the content, such as `image/png` or `application/pdf`. |
| `source` | `AttachmentSource` | Where the content comes from. |

### base64

```rust,ignore
pub fn base64(media_type: impl Into<String>, data: impl Into<String>) -> Attachment
```

Creates an attachment from content that is encoded as Base64.

### url

```rust,ignore
pub fn url(media_type: impl Into<String>, url: impl Into<String>) -> Attachment
```

Creates an attachment that the provider fetches. Read [`AttachmentSource::Url`](#attachmentsource) first.

### inline_data

```rust,ignore
pub fn inline_data(&self) -> Option<&str>
```

Returns the encoded content. It is `None` for an address.

### wire_len

```rust,ignore
pub fn wire_len(&self) -> usize
```

Returns about how many bytes the attachment adds to a request. For an address this is only the length of the address.

## Role

Who wrote a message.

| Case | What it means |
| --- | --- |
| `System` | Your instructions. The model trusts them most. |
| `User` | Questions, results of tools and requests to repair a reply. |
| `Assistant` | The replies of the model. |

## AttachmentSource

Where the content of an attachment comes from.

| Case | What it means |
| --- | --- |
| `Base64(String)` | The content itself, encoded as Base64. Nothing is fetched, so prefer this. |
| `Url(String)` | An address from which the provider fetches the content. The request does not come from your network, so your own rules for outgoing traffic do not apply. Never use an address that a model or a stranger wrote. |

## Next steps

* [Send images and documents](../../models/images-and-documents.md)
* [Hold a conversation](../../data/conversations.md)
