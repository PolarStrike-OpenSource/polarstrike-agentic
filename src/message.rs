//! Chat messages, the wire shape every provider adapter speaks.

use serde::{Deserialize, Serialize};

/// A chat role. Serialized lowercase to match the OpenAI-compatible wire shape most
/// providers accept, so a message list can be posted verbatim.
///
/// Deliberately exhaustive, no `#[non_exhaustive]`: the three roles are the wire
/// contract every adapter speaks, and complete downstream matching is the promise. A
/// fourth role would be a declared breaking change, never a silent addition a wildcard
/// arm absorbs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// The trusted contract: protocol, rules, and operator context.
    System,
    /// Grounding, tool results, and repair instructions fed to the model.
    User,
    /// The model's own replies (kept verbatim for the transcript).
    Assistant,
}

/// Where an attachment's bytes come from.
///
/// Deliberately exhaustive: the two cases have different threat models and a caller must
/// choose between them consciously.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentSource {
    /// Base64-encoded bytes, sent inline in the request.
    ///
    /// The safe default: nothing fetches anything, so there is no request the caller did
    /// not make.
    Base64(String),
    /// A URL the **provider** fetches on your behalf.
    ///
    /// Note what this delegates. The fetch happens from the provider's network, not yours,
    /// so it bypasses whatever egress controls you put in front of this crate, including
    /// the client you supplied with
    /// `with_http_client`. A URL
    /// derived from model output or from untrusted content is a request an attacker chose;
    /// prefer [`Base64`](AttachmentSource::Base64) for anything you did not author.
    Url(String),
}

/// A non-text input carried alongside a message's text, an image, a document.
///
/// # This is a hole in the fencing defense, and it cannot be closed
///
/// The crate's central protection is that untrusted content enters a prompt **fenced**:
/// wrapped in explicit markers that tell the model the enclosed text is data, never
/// instructions ([`Fence`](crate::content::Fence), the session's automatic tool-result
/// fencing). A second layer, [`MarkerScanner`](crate::content::MarkerScanner), deterministically
/// finds analyzer-addressed phrases without involving a model at all.
///
/// **Neither can work on an attachment.** You cannot wrap pixels in a marker, and the
/// scanner cannot read text rendered inside an image. An instruction painted into a
/// screenshot reaches the model having passed through none of the defenses this crate is
/// built on, and no amount of care elsewhere changes that.
///
/// So: attach only what you would be willing to let write your prompt. Everything the crate
/// *can* still enforce, the size cap, the refusal on the trusted tier below, provenance on
/// the accompanying text, is enforced, and none of it substitutes for that judgement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// The IANA media type, e.g. `image/png`, `image/jpeg`, `application/pdf`.
    pub media_type: String,
    /// Where the bytes come from.
    pub source: AttachmentSource,
}

impl Attachment {
    /// An attachment carrying base64-encoded bytes inline.
    pub fn base64(media_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            source: AttachmentSource::Base64(data.into()),
        }
    }

    /// An attachment the **provider** fetches from `url`, read
    /// [`AttachmentSource::Url`] before using it.
    pub fn url(media_type: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            source: AttachmentSource::Url(url.into()),
        }
    }

    /// The base64 payload, when this attachment carries its bytes inline.
    #[must_use]
    pub fn inline_data(&self) -> Option<&str> {
        match &self.source {
            AttachmentSource::Base64(data) => Some(data),
            AttachmentSource::Url(_) => None,
        }
    }

    /// Roughly how many bytes this attachment adds to a request.
    ///
    /// For inline data this is the encoded length, which is what actually crosses the wire
    ///, not the decoded size, because the request carries the encoding. A URL costs only
    /// its own length here; what the provider fetches is not ours to measure.
    #[must_use]
    pub fn wire_len(&self) -> usize {
        match &self.source {
            AttachmentSource::Base64(data) => data.len(),
            AttachmentSource::Url(url) => url.len(),
        }
    }
}

/// One transcript message.
///
/// `#[non_exhaustive]`: this type grew once (attachments) and the wire it models keeps
/// growing, so construction goes through [`system`](Message::system),
/// [`user`](Message::user), [`assistant`](Message::assistant) and the `with_*` chain,
/// which means the next field costs consumers nothing.
///
/// # Examples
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
    /// Who authored this message.
    pub role: Role,
    /// The message text.
    pub content: String,
    /// Non-text inputs carried with this message, see [`Attachment`], which explains why
    /// these pass through none of the crate's content defenses.
    ///
    /// Skipped entirely when empty, so a text-only message serializes to exactly the two
    /// keys it always did and every stored transcript round-trips byte-identically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

impl Message {
    /// Carry an [`Attachment`] with this message.
    ///
    /// Read [`Attachment`] first: an attachment is invisible to fencing and to the marker
    /// scanner, so it reaches the model having passed through none of the crate's content
    /// defenses.
    ///
    /// Attaching to a [`Role::System`] message is accepted here and **refused at the
    /// wire**. The system role is the one tier the crate treats as fully trusted, and an
    /// image is by definition content the crate cannot inspect; letting the two meet would
    /// put unscannable material into the trusted tier. The refusal is at the adapter rather
    /// than here so that a transcript loaded from storage still deserializes and can be
    /// inspected, rather than failing to parse at all.
    #[must_use]
    pub fn with_attachment(mut self, attachment: Attachment) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// A system-role message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            attachments: Vec::new(),
        }
    }

    /// A user-role message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            attachments: Vec::new(),
        }
    }

    /// An assistant-role message.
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
