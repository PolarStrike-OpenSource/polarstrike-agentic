//! The messages of a conversation, with the images and documents they can carry.

use serde::{Deserialize, Serialize};

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Your instructions. The model trusts them most.
    System,
    /// Questions, results of tools and requests to repair a reply.
    User,
    /// The replies of the model.
    Assistant,
}

/// Where the content of an attachment comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentSource {
    /// The content itself, encoded as Base64. Nothing is fetched, so prefer this.
    Base64(String),
    /// An address from which the provider fetches the content.
    ///
    /// The request does not come from your network, so your own rules for outgoing traffic do
    /// not apply. Never use an address that a model or a stranger wrote.
    Url(String),
}

/// An image or a document that goes with a message.
///
/// It cannot be put inside a fence and cannot be scanned. Text in an image can contain
/// instructions for the model, and nothing in this crate will notice. Give a run that reads
/// attachments from strangers no tools that change something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// The type of the content, such as `image/png` or `application/pdf`.
    pub media_type: String,
    /// Where the content comes from.
    pub source: AttachmentSource,
}

impl Attachment {
    /// Creates an attachment from content that is encoded as Base64.
    pub fn base64(media_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            source: AttachmentSource::Base64(data.into()),
        }
    }

    /// Creates an attachment that the provider fetches. Read [`AttachmentSource::Url`] first.
    pub fn url(media_type: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            source: AttachmentSource::Url(url.into()),
        }
    }

    /// Returns the encoded content. It is `None` for an address.
    #[must_use]
    pub fn inline_data(&self) -> Option<&str> {
        match &self.source {
            AttachmentSource::Base64(data) => Some(data),
            AttachmentSource::Url(_) => None,
        }
    }

    /// Returns about how many bytes the attachment adds to a request. For an address this is
    /// only the length of the address.
    #[must_use]
    pub fn wire_len(&self) -> usize {
        match &self.source {
            AttachmentSource::Base64(data) => data.len(),
            AttachmentSource::Url(url) => url.len(),
        }
    }
}

/// One message of a conversation. Create it with [`system`](Self::system), [`user`](Self::user)
/// or [`assistant`](Self::assistant).
///
/// ```
/// use polarstrike_agentic::message::{Message, Role};
///
/// let transcript = [
///     Message::system("You are a concise analyst."),
///     Message::user("Summarize the alert."),
///     Message::assistant("A failed login burst from one address."),
/// ];
/// assert_eq!(transcript[1].role, Role::User);
/// assert!(transcript.iter().all(|message| message.attachments.is_empty()));
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Message {
    /// Who wrote it.
    pub role: Role,
    /// The text.
    pub content: String,
    /// The images and documents that go with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

impl Message {
    /// Adds an image or a document.
    ///
    /// Add it to a message of the user. Providers of this crate refuse attachments in a system
    /// message, because nothing that cannot be checked belongs there.
    #[must_use]
    pub fn with_attachment(mut self, attachment: Attachment) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// Creates a message with your instructions.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            attachments: Vec::new(),
        }
    }

    /// Creates a message of the user.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            attachments: Vec::new(),
        }
    }

    /// Creates a message of the model, for example to continue an earlier conversation.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            attachments: Vec::new(),
        }
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::*;

    #[test]
    fn a_text_only_message_serializes_to_exactly_the_two_keys_it_always_did() {
        // Attachments are skipped when empty, so every stored transcript, and the OpenAI
        // wire, which IS this derive, is byte-identical to before this feature existed.
        let value = serde_json::to_value(Message::user("hello")).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "role": "user", "content": "hello" })
        );
    }

    #[test]
    fn a_transcript_written_before_attachments_still_loads() {
        let historical = serde_json::json!({ "role": "user", "content": "hi" });
        let message: Message = serde_json::from_value(historical).unwrap();
        assert!(message.attachments.is_empty());
        assert_eq!(message.content, "hi");
    }

    #[test]
    fn wire_len_measures_what_actually_crosses_the_wire() {
        // The encoded length, not the decoded size: the request carries the encoding, so
        // that is what the cap must bound.
        let inline = Attachment::base64("image/png", "AAAA");
        assert_eq!(inline.wire_len(), 4);
        assert_eq!(inline.inline_data(), Some("AAAA"));

        let remote = Attachment::url("image/png", "https://example.test/a.png");
        assert_eq!(remote.wire_len(), 26);
        assert_eq!(
            remote.inline_data(),
            None,
            "a URL carries no bytes of its own"
        );
    }
}
