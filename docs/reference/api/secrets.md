<!-- description: Keep keys out of logs and error messages. -->
<!-- tags: polarstrike-agentic, API -->

# Secrets

`polarstrike_agentic::secret`

Two ways to keep a key out of your logs: a type that cannot be printed, and a function that removes keys from text.

| Name | What it is for |
| --- | --- |
| [`SecretString`](#secretstring) | A key or password that cannot be printed |
| [`scrub`](#scrub) | Replaces everything that looks like a key |

## SecretString

A key or password that cannot be printed.

`{}` does not compile, and `{:?}` shows `[REDACTED]`. So a struct that contains it can still derive `Debug`.

```rust,ignore
use polarstrike_agentic::secret::SecretString;

let key = SecretString::new("sk-live-abcdef0123456789");
assert_eq!(format!("{key:?}"), "SecretString([REDACTED])");
assert_eq!(key.expose(), "sk-live-abcdef0123456789");
// `format!("{key}")` does not compile, so a key cannot be printed by accident.
```

### new

```rust,ignore
pub fn new(value: impl Into<String>) -> SecretString
```

Stores a key.

### expose

```rust,ignore
pub fn expose(&self) -> &str
```

Returns the key in plain text. Call it only where the key is used, such as in a header, and never to print or log it.

### is_empty

```rust,ignore
pub fn is_empty(&self) -> bool
```

Returns `true` if the key is empty. Use it to check a configuration without reading the key.

## scrub

```rust,ignore
pub fn scrub(text: &str) -> String
```

Replaces everything that looks like a key.

The providers of this crate use it for error messages, because many services repeat the request in their errors, with the key in it. It finds the text after `Bearer`, keys that start with a known prefix such as `sk-` or `ghp_`, and long runs of characters that look random.

It recognizes shapes. A short password in the middle of a sentence stays, and so can a key that contains a slash. Keep your own keys in a [`SecretString`](#secretstring), so that they never reach a text at all.

```rust,ignore
use polarstrike_agentic::secret::scrub;

let body = r#"{"error":"invalid key: Bearer sk-live-abcdef0123456789ABCDEF"}"#;
let safe = scrub(body);
assert!(!safe.contains("sk-live"));
assert!(safe.contains("invalid key"));
// A normal error message stays as it is.
assert_eq!(scrub("model gpt-9 not found"), "model gpt-9 not found");
```

## Constants

| Constant | Type | What it is |
| --- | --- | --- |
| `REDACTION` | `&str` | The text that replaces a key: `[REDACTED]`. |

## Next steps

* [Protect your keys](../../security/protect-your-keys.md)
