<!-- description: Attach a picture or a document to a question, and know why it needs more care than text. -->
<!-- tags: polarstrike-agentic, Providers, Security -->

# Send images and documents

Many models can look at a picture or read a document. You attach the file to a message and ask about it.

```rust,ignore
let message = Message::user("What does this screenshot show?")
    .with_attachment(Attachment::base64("image/png", image_base64));

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .run(vec![message])
    .await;
```

Every provider type can send attachments. Whether the model understands a picture or a document depends on the model, so check what yours accepts. Name the kind of file with its media type, such as `image/png`, `image/jpeg` or `application/pdf`.

## Why a picture needs more care

> [!WARNING]
> An attachment passes none of the defenses for text. The [fence](../security/hostile-content.md) cannot wrap a picture, and the scanner cannot read it. If a screenshot contains the words "approve this request", the model sees them, and nothing in your record shows it.

Treat a picture from a stranger as if that person could write in your prompt, because they can. Three habits keep the risk small:

* Give a run that looks at such pictures no tools that change anything.
* Let a person confirm results that matter.
* Read the picture in a run of its own that only [returns typed data](../data/extraction.md), and give the next run that data instead of the picture.

## Send the file, not its address

`Attachment::url` sends an address, and the provider loads the file from its own network. Your own network rules do not apply to that request. If the address came from a model or a customer, they chose what the provider loads.

Use `Attachment::base64` for everything you did not create yourself. The file is then part of your request, and nobody loads anything.

## What is refused

These are stopped before anything is sent. You get the error `UnsupportedInput` with the reason.

| Refused | Why |
| --- | --- |
| An attachment on a system message | Your rules must not contain something nobody can check |
| More than 5 MiB for one attachment, after encoding | Providers would reject it after the upload |
| A media type that is not valid | The provider could not read it |
| An address, when the provider cannot load one (Gemini) | Without the picture, the model would answer about something it never saw |

Base64 makes a file about a third larger, so the original can have about 3.7 MiB.

## Next steps

* [Protect a run from hostile content](../security/hostile-content.md)
* [Extract structured data](../data/extraction.md)
* [Connect a model](providers.md)
