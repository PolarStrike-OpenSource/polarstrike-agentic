<!-- description: Turn a text into a value of your own type. -->
<!-- tags: polarstrike-agentic, API -->

# Extractor

`polarstrike_agentic::extract`

Turns a text into a value of your own type, without tools and without a loop.

The text is treated as untrusted and put inside a fence. If the reply does not fit your type, the model may try again a few times. After that you get an error.

| Name | What it is for |
| --- | --- |
| [`Extractor`](#extractor-1) | Reads values of your own type out of text |
| [`ExtractReport`](#extractreport) | What an extraction used, next to the value it returned |
| [`ExtractError`](#extracterror) | Why no value could be read |

## Extractor

Reads values of your own type out of text.

### new

```rust,ignore
pub fn new(provider: &'a dyn Provider, params: ChatParams) -> Extractor<'a>
```

Creates an extractor. The model may correct its reply twice.

### with_max_repairs

```rust,ignore
pub fn with_max_repairs(self, max_repairs: u32) -> Extractor<'a>
```

Changes how often the model may correct its reply.

### extract

```rust,ignore
pub async fn extract<T: DeserializeOwned>(
    &self,
    instructions: &str,
    input: &str,
) -> Result<(T, ExtractReport), ExtractError>
```

Reads a `T` out of `input`.

`instructions` is your part. Name the fields and their types there, because the model does not see the type. `input` is the text, which nobody has to trust.

**Errors.** Returns [`ExtractError::Provider`](#extracterror) if the model does not answer, and [`ExtractError::Invalid`](#extracterror) if no reply fits the type.

## ExtractReport

What an extraction used, next to the value it returned.

| Field | Type | What it holds |
| --- | --- | --- |
| `usage` | `Usage` | The tokens and the model calls. |
| `fence_markers_neutralized` | `usize` | How many markers were found in the text and replaced. Ordinary text does not contain them, so a number above zero is worth an alert. |

## ExtractError

Why no value could be read.

| Case | What it means |
| --- | --- |
| `Provider(ProviderError)` | The model did not answer. |
| `Invalid { attempts, last_error }` | The model answered, but never in a form that fits the type. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Invalid.attempts` | `u32` | How many times the model was called. |
| `Invalid.last_error` | `String` | What was wrong with the last reply. |

## Next steps

* [Extract structured data](../../data/extraction.md)
