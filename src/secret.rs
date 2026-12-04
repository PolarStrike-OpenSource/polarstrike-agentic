//! Credential containment: a string that cannot be printed, and a scrubber for text that
//! might carry one.
//!
//! Two different problems, one module, because they are the same rule from two sides:
//!
//! - [`SecretString`] holds a credential the framework was *given* (an API key). It has no
//!   [`Display`](std::fmt::Display), and its [`Debug`] prints a fixed redaction marker, so
//!   a provider adapter can still `#[derive(Debug)]` without its key ever reaching a log
//!   line, a span, or a panic message.
//! - [`scrub`] sanitizes text the framework *received* (an upstream error body). Endpoints
//!   echo request material into failure responses, so a captured body is a plausible route
//!   for a key to arrive back inside an error and be logged by the consumer.
//!
//! Neither is a substitute for the other, and neither is optional: an adapter takes its key
//! as a `SecretString`, and every captured response body passes through `scrub`.

use std::fmt;

/// A credential that cannot be printed.
///
/// The inner value is reachable only through [`SecretString::expose`], a deliberately
/// awkward name, because every call site is a place a secret leaves containment and should
/// be visible in review. [`Debug`] renders `SecretString([REDACTED])` regardless of
/// content, and [`Display`](std::fmt::Display) is **not implemented**, so `{}` on a secret
/// is a compile error rather than a leak.
///
/// ```
/// use polarstrike_agentic::secret::SecretString;
///
/// let key = SecretString::new("sk-live-abcdef0123456789");
/// assert_eq!(format!("{key:?}"), "SecretString([REDACTED])");
/// assert_eq!(key.expose(), "sk-live-abcdef0123456789");
/// // `format!("{key}")` does not compile: SecretString has no Display.
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    /// Contain a credential.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The contained credential, in the clear.
    ///
    /// Call this only where the secret is actually used, building an `Authorization`
    /// header, signing a request. Never to log, compare loosely, or format it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the contained credential is empty. Useful for a configuration check that
    /// must not expose the value.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString([REDACTED])")
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

/// The marker substituted for every secret-shaped run [`scrub`] removes.
pub const REDACTION: &str = "[REDACTED]";

/// Replace secret-shaped substrings in `text` with [`REDACTION`].
///
/// Applied to every upstream response body the framework captures into a
/// `ProviderError` (client ring), because endpoints routinely echo
/// request material, including the `Authorization` header that failed, back in an error
/// payload, and consumers log those errors.
///
/// What it removes, deliberately conservative so a real diagnostic (`model not found`,
/// `context length exceeded`) survives intact:
///
/// - a bearer token following `Bearer` / `bearer`;
/// - a vendor-prefixed key, `sk-` (which covers `sk-ant-` and `sk-proj-`), `ghp_`, `gho_`,
///   `ghs_`, `xoxb-`, `xoxp-`, `AIza`;
/// - any unbroken run of 32+ characters over `[A-Za-z0-9-_+]` that *also* carries a digit or
///   mixes case, the density an opaque credential has and prose does not. A run that is all
///   one case with no digit is left alone. `.` and `/` are not token characters, so a
///   standard-alphabet base64 credential splits at every `/` and each fragment is judged on
///   its own length.
///
/// It is a containment layer, not a guarantee: a credential shaped like an English word
/// survives it. The primary defense is that adapters never put a key where it can be
/// echoed in the first place, this catches what the endpoint sends back.
///
/// ```
/// use polarstrike_agentic::secret::scrub;
///
/// let body = r#"{"error":"invalid key: Bearer sk-live-abcdef0123456789ABCDEF"}"#;
/// let safe = scrub(body);
/// assert!(!safe.contains("sk-live"));
/// assert!(safe.contains("invalid key"));
/// // A plain diagnostic is untouched.
/// assert_eq!(scrub("model gpt-9 not found"), "model gpt-9 not found");
/// ```
#[must_use]
/// # What this does not catch
///
/// The tokenizer splits on `/`, so a base64 credential containing one is measured in pieces:
/// an AWS secret access key (`wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY`) becomes three runs
/// of 13, 7 and 18 characters and none reaches the 32-character floor.
///
/// Adding `/` to the token alphabet closes that, and was measured before being rejected: across
/// eight realistic error lines it newly redacted an Azure *deployment name*
/// (`.../deployments/gpt4`), a `file not found:` path, and an S3 artifact key, three of
/// eight, and in each case the exact substring an operator needs to act on the error. A
/// redactor that eats the diagnosis to catch one more shape has moved the damage rather than
/// removed it, so the trade was declined and written down instead.
///
/// This is the *heuristic* half, and `SECURITY.md` already scopes it: a bypass of the
/// heuristic is a hardening suggestion, a bypass of the mechanism is a vulnerability. Put
/// credentials in [`SecretString`] and they never reach here at all.
pub fn scrub(text: &str) -> String {
    // Distinctive enough that nothing else in an error body starts with them. `sk_` is
    // Stripe's spelling of the same idea as `sk-`; `AKIA` is an AWS access key id, which is
    // twenty characters and so never reaches the length heuristic; `eyJ` is base64 for `{"`,
    // which is how every JWT begins and nothing else does.
    const VENDOR_PREFIXES: [&str; 11] = [
        "sk-", "sk_", "ghp_", "gho_", "ghs_", "xoxb-", "xoxp-", "xapp-", "AIza", "AKIA", "eyJ",
    ];

    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    while !rest.is_empty() {
        // A token is a maximal run of characters that could belong to a credential. Split
        // on everything else so JSON punctuation and prose are preserved verbatim.
        let start = match rest.find(is_token_char) {
            Some(index) => index,
            None => {
                out.push_str(rest);
                break;
            }
        };
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail.find(|c: char| !is_token_char(c)).unwrap_or(tail.len());
        let (token, remainder) = tail.split_at(end);

        // `Bearer <token>`, redact whatever follows the scheme, whatever it looks like.
        // `Basic` too: it is the other standard HTTP auth scheme and it carries
        // `user:password` base64-encoded, which is short enough to slip the length heuristic
        // below (`dXNlcjpodW50ZXIy` is sixteen characters). Handling one scheme and not its
        // twin is the asymmetry this crate keeps finding in itself.
        let after_scheme = ends_with_ignore_ascii_case(out.trim_end(), "bearer")
            || ends_with_ignore_ascii_case(out.trim_end(), "basic");
        // `api_key=…`, `token=…`, `password=…`, the NAME says it is a credential, so the
        // value is redacted at any length. Without this a short key in a URL query string
        // survived: the length heuristic below needs 32 characters, and plenty of real keys
        // are shorter. Transport errors carry the request URL, so this is a live path.
        let after_named = follows_credential_parameter(&out);
        // `scheme://user:password@host`, same reasoning for the userinfo half.
        let after_userinfo = out.ends_with(':') && out.contains("//") && remainder.starts_with('@');

        if after_scheme
            || after_named
            || after_userinfo
            || VENDOR_PREFIXES.iter().any(|p| token.starts_with(p))
            || is_opaque_credential(token)
        {
            out.push_str(REDACTION);
        } else {
            out.push_str(token);
        }
        rest = remainder;
    }
    out
}

/// Parameter names whose value is a credential whatever it looks like.
///
/// Matched on the name rather than the value because the value is the thing we cannot
/// judge: a 17-character API key is indistinguishable from a request id by shape, and the
/// length heuristic that catches opaque runs needs 32 characters. The name is the only
/// reliable signal, and it is one an endpoint controls far less than the value.
const CREDENTIAL_PARAMETERS: [&str; 13] = [
    "jwt",
    "key",
    "apikey",
    "api_key",
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "secret",
    "client_secret",
    "password",
    "passwd",
    "signature",
];

/// Whether what has been emitted so far ends with `<credential-name>=`, meaning the token
/// about to be written is that parameter's value.
///
/// Deliberately requires the `=` form, so this fires on query strings and form encodings
/// and not on prose or JSON (`"key": "value"` uses `":`), which keeps over-redaction to the
/// shapes that actually carry secrets.
fn follows_credential_parameter(emitted: &str) -> bool {
    let Some(head) = emitted.strip_suffix('=') else {
        return false;
    };
    // The parameter name is the token run immediately before the `=`.
    //
    // `rfind` returns the byte index where the matching char STARTS, so `index + 1` lands
    // inside that char whenever it is multi-byte and the slice below panics: `scrub` runs on
    // provider error bodies and on model replies, both arbitrary upstream text, so
    // `note\u{2014}token=abc` or `\u{00e9}api_key=abc` crashed the run that was trying to
    // redact them. A panic in the redactor is the worst possible place for one. It is
    // reachable from exactly the input it exists to handle.
    //
    // Walking `char_indices` in reverse gives the char as well as its offset, so the name
    // starts at `index + c.len_utf8()`, past the whole char, whatever its width. The
    // neighbouring `ends_with_ignore_ascii_case` already says this in its own doc comment
    // ("slicing the tail directly would panic on a multi-byte character boundary, and an
    // error body is arbitrary upstream text"); the hazard was understood and fixed on one
    // side of it.
    let name_start = head
        .char_indices()
        .rev()
        .find(|(_, c)| !is_token_char(*c))
        .map_or(0, |(index, c)| index + c.len_utf8());
    let name = &head[name_start..];
    CREDENTIAL_PARAMETERS
        .iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

/// Whether `haystack` ends with `suffix`, ASCII-case-insensitively. Byte-wise on purpose:
/// slicing the tail directly would panic on a multi-byte character boundary, and an error
/// body is arbitrary upstream text.
fn ends_with_ignore_ascii_case(haystack: &str, suffix: &str) -> bool {
    let (haystack, suffix) = (haystack.as_bytes(), suffix.as_bytes());
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// Characters a credential can be built from. Deliberately includes `-` and `_` (vendor
/// prefixes and base64url) but not `.` or `/`, so URLs and sentences split into words.
fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '+'
}

/// Whether a token looks like an opaque credential rather than a word: long, and drawn
/// from the base64/hex alphabet with the mixed-case or digit density that natural language
/// does not have.
fn is_opaque_credential(token: &str) -> bool {
    if token.len() < 32 {
        return false;
    }
    let digits = token.chars().filter(char::is_ascii_digit).count();
    let upper = token.chars().filter(|c| c.is_ascii_uppercase()).count();
    // A 32+ character run containing digits, or mixing case, is not a word.
    digits > 0 || (upper > 0 && upper < token.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_multibyte_character_before_a_credential_parameter_does_not_panic() {
        // `follows_credential_parameter` located the parameter name with
        // `rfind(non-token) + 1`, and `rfind` returns the byte index where the matching char
        // STARTS - so `+ 1` landed inside any multi-byte char and the slice panicked.
        //
        // `scrub` runs on provider error bodies (which carry the request URL) and on the
        // protocol-violation excerpt of a model reply. Both are arbitrary upstream text, so
        // this crashed the run that was trying to redact them: a model emitting an em dash
        // before `token=` was enough. A panic in the redactor is the worst place for one -
        // it is reachable from exactly the input the function exists to handle.
        //
        // Confirmed before the fix: three of the four below aborted.
        for (text, expected) in [
            ("note\u{2014}token=abc", "note\u{2014}token=[REDACTED]"),
            (
                "caf\u{00e9} password=hunter2",
                "caf\u{00e9} password=[REDACTED]",
            ),
            (
                "\u{4e2d}\u{6587}secret=x",
                "\u{4e2d}\u{6587}secret=[REDACTED]",
            ),
            ("\u{00e9}api_key=abc", "\u{00e9}api_key=[REDACTED]"),
        ] {
            assert_eq!(
                scrub(text),
                expected,
                "{text:?} must be redacted, not panicked on"
            );
        }

        // The multi-byte char must not swallow the name either: redaction still happens
        // because the name is read correctly, not because everything before `=` is ignored.
        assert_eq!(
            scrub("\u{2014}notasecret=abc"),
            "\u{2014}notasecret=abc",
            "a name that is not a credential parameter is left alone - the fix reads the \
             name, it does not redact on sight"
        );

        // And a lone multi-byte char at the very end of a token run, with nothing after it.
        assert_eq!(scrub("\u{2014}="), "\u{2014}=");
        assert_eq!(scrub("="), "=");
    }

    #[test]
    fn a_credential_named_by_its_parameter_is_redacted_at_any_length() {
        // The hole this closes: the length heuristic needs 32 characters, so a short key in
        // a URL query string survived scrubbing entirely. Transport errors carry the request
        // URL, `reqwest`'s Display puts it there, and consumers log those, so this was a
        // live disclosure path in both the provider adapters and the MCP transport.
        for (input, secret) in [
            (
                "error sending request for url (http://h/rpc?api_key=AKIAEXAMPLESECRET)",
                "AKIAEXAMPLESECRET",
            ),
            ("url (https://h/v1?token=abc123def456)", "abc123def456"),
            ("POST /v1?client_secret=s3cr3t99 failed", "s3cr3t99"),
            ("url (https://user:hunter2@h/v1)", "hunter2"),
        ] {
            let scrubbed = scrub(input);
            assert!(
                !scrubbed.contains(secret),
                "{secret} survived scrubbing: {scrubbed}"
            );
            assert!(scrubbed.contains(REDACTION), "{scrubbed}");
        }
    }

    #[test]
    fn an_ordinary_parameter_is_left_alone() {
        // Over-redaction has a cost too: an error excerpt exists to tell an operator what
        // went wrong, and redacting the model name would remove the diagnosis.
        let untouched = "url (https://h/v1?model=gpt-4o&stream=true&temperature=0)";
        assert_eq!(scrub(untouched), untouched);
        assert_eq!(scrub("model gpt-9 not found"), "model gpt-9 not found");
        // `=` is required, so JSON keeps its shape: `"key": "value"` is not a query string.
        let json = r#"{"key": "gpt-4o", "note": "short"}"#;
        assert_eq!(scrub(json), json);
    }

    #[test]
    fn a_secret_never_renders_its_value() {
        let secret = SecretString::new("sk-live-abcdef0123456789");
        assert_eq!(format!("{secret:?}"), "SecretString([REDACTED])");
        // Nested in a derived Debug, the containment still holds.
        #[derive(Debug)]
        struct Adapter {
            base_url: String,
            api_key: SecretString,
        }
        let rendered = format!(
            "{:?}",
            Adapter {
                base_url: "https://example.test".into(),
                api_key: secret.clone(),
            }
        );
        assert!(!rendered.contains("sk-live"), "rendered: {rendered}");
        assert!(rendered.contains("[REDACTED]"));
        // The value is still reachable where it is actually needed, the one place a
        // credential leaves containment is the code that builds the auth header.
        let adapter = Adapter {
            base_url: "https://example.test".into(),
            api_key: secret.clone(),
        };
        assert_eq!(adapter.api_key.expose(), "sk-live-abcdef0123456789");
        assert_eq!(adapter.base_url, "https://example.test");
        assert_eq!(secret.expose(), "sk-live-abcdef0123456789");
    }

    #[test]
    fn secret_conversions_and_emptiness() {
        assert_eq!(SecretString::from("a".to_string()).expose(), "a");
        assert_eq!(SecretString::from("b").expose(), "b");
        assert!(SecretString::new("").is_empty());
        assert!(!SecretString::new("x").is_empty());
        assert_eq!(SecretString::new("x"), SecretString::new("x"));
    }

    #[test]
    fn scrub_removes_bearer_tokens_and_vendor_keys() {
        let body =
            r#"{"error":{"message":"Incorrect API key provided: sk-ant-api03-AAAABBBBCCCC"}}"#;
        let safe = scrub(body);
        assert!(!safe.contains("sk-ant"), "safe: {safe}");
        assert!(safe.contains("Incorrect API key provided"));

        let header = "authorization: Bearer eyJhbGciOiJIUzI1NiJ9";
        let safe = scrub(header);
        assert!(!safe.contains("eyJhbGciOiJIUzI1NiJ9"), "safe: {safe}");

        // Lower-case scheme too.
        assert!(!scrub("bearer abcdefabcdef").contains("abcdefabcdef"));

        for key in [
            "ghp_0123456789abcdefghij",
            "gho_0123456789abcdefghij",
            "ghs_0123456789abcdefghij",
            "xoxb-0123-4567-abcdef",
            "xoxp-0123-4567-abcdef",
            "AIzaSyA0123456789abcdefgh",
        ] {
            let safe = scrub(&format!("token={key} end"));
            assert!(!safe.contains(key), "leaked {key}: {safe}");
            assert!(safe.contains("end"), "truncated: {safe}");
        }
    }

    #[test]
    fn scrub_removes_long_opaque_runs_but_keeps_diagnostics() {
        let opaque = "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8";
        assert!(opaque.len() >= 32);
        let safe = scrub(&format!("key {opaque} rejected"));
        assert!(!safe.contains(opaque), "safe: {safe}");
        assert!(safe.contains("rejected"));

        // Real diagnostics survive byte-for-byte, the whole point of scrubbing rather
        // than dropping the body.
        for message in [
            "model gpt-9 not found",
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens","type":"invalid_request_error"}}"#,
            "rate limit reached for gpt-4o in organization org-abc on tokens per min",
            "",
        ] {
            assert_eq!(scrub(message), message, "mangled: {message}");
        }
    }

    #[test]
    fn scrub_keeps_long_lowercase_prose_runs() {
        // 32+ characters but all one case and no digits: a word-like run, not a credential.
        let word = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(word.len() >= 32);
        assert_eq!(scrub(word), word);
        // Boundary: exactly 31 token characters with digits is below the length floor.
        let short = "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p";
        assert_eq!(short.len(), 31);
        assert_eq!(scrub(short), short);
    }

    #[test]
    fn scrub_handles_text_with_no_token_characters() {
        assert_eq!(scrub("!!! ... ???"), "!!! ... ???");
        assert_eq!(scrub("   "), "   ");
    }

    #[test]
    fn real_world_credential_shapes_are_redacted() {
        // Written from the vendors' documented formats rather than from this module's own
        // idea of what a key looks like. Five of these leaked when the corpus was first run:
        // an AWS access key id (twenty characters, under the length floor), a Stripe test key
        // (`sk_`, where only `sk-` was listed), a JWT (`eyJ`, split at its dots into short
        // runs), a Slack app token, and `Authorization: Basic` -- which carries
        // `user:password` base64-encoded and was the twin of a scheme already handled.
        for (label, secret, context) in [
            (
                "aws access key id",
                "AKIAIOSFODNN7EXAMPLE",
                "denied for {} in us-east-1",
            ),
            ("stripe test key", "sk_test_4eC39H", "charge failed: {}"),
            (
                "stripe live key",
                // Split, so the source never holds a complete key shape for scanners to flag.
                concat!("sk_live_", "51H8xAbCdEfGhIjKlMnOpQrStUv"),
                "charge failed: {}",
            ),
            (
                "jwt in a cookie",
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.dBjftJeZ",
                "Cookie: jwt={}",
            ),
            (
                "slack app token",
                "xapp-1-A012BCDEF-1234567890-abcdef",
                "socket {} rejected",
            ),
            (
                "http basic auth",
                "dXNlcjpodW50ZXIy",
                "Authorization: Basic {}",
            ),
            (
                "github fine-grained",
                "github_pat_11ABCDEFG0abcdefghij_KLMNOPQRSTUVwxyz",
                "token {} bad",
            ),
            (
                "azure 32-hex",
                "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6",
                "api-key {} invalid",
            ),
        ] {
            let text = context.replace("{}", secret);
            let scrubbed = scrub(&text);
            assert!(
                !scrubbed.contains(secret),
                "{label} survived scrubbing: {scrubbed}"
            );
        }
    }

    #[test]
    fn scrubbing_leaves_the_diagnosis_an_operator_needs() {
        // The other direction, and the reason `/` is not a token character. Each of these is
        // a realistic error line whose informative part must survive.
        for (must_survive, line) in [
            (
                "deployments/gpt4",
                "POST https://management.azure.com/subscriptions/0000/resourceGroups/rg1/providers/Microsoft.CognitiveServices/accounts/acct/deployments/gpt4 failed",
            ),
            (
                "/usr/local/lib/polarstrike/config/defaults/v2/settings.toml",
                "file not found: /usr/local/lib/polarstrike/config/defaults/v2/settings.toml",
            ),
            (
                "src/provider/openai.rs:412",
                "trace: src/provider/openai.rs:412 in parse_chat_response",
            ),
        ] {
            let scrubbed = scrub(line);
            assert!(
                scrubbed.contains(must_survive),
                "scrubbing ate the diagnosis: {must_survive:?} is gone from {scrubbed}"
            );
        }
    }
}
