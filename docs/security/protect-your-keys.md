<!-- description: How provider keys stay out of logs and errors, what the cleaning catches, and what it cannot. -->
<!-- tags: polarstrike-agentic, Security -->

# Protect your keys

Keys rarely leak through a break-in. They leak through a log line, a debug print or an error message that repeats the request. The framework closes those three ways. This page shows how, and where the protection ends.

## A key that cannot be printed

Every provider keeps your key in a `SecretString`. It has no text form, so `println!("{key}")` does not compile. Its debug form is always the same placeholder, whatever it holds.

**src/main.rs**

```rust
use polarstrike_agentic::provider::openai::OpenAiCompat;
use polarstrike_agentic::secret::{SecretString, scrub};

fn main() {
    let key = SecretString::new("sk-demo-0123456789");
    println!("{key:?}");

    // The same holds for anything that contains a key.
    let provider = OpenAiCompat::new("https://api.example.com/v1", Some("sk-demo-0123456789".into()));
    println!("{}", format!("{provider:?}").contains("sk-demo"));

    // Text a provider sends back is cleaned before it becomes an error.
    println!("{}", scrub("401 invalid key: Bearer sk-demo-0123456789"));
    println!("{}", scrub("404 model small-1 not found"));
}
```

**Output**

```text
SecretString([REDACTED])
false
401 invalid key: Bearer [REDACTED]
404 model small-1 not found
```

When you need the key itself, for example to sign a request of your own, call `expose()`. Search your code for that word to find every place where a key leaves its container.

## Errors are cleaned for you

Some providers repeat the request in an error, including the key that failed. Each error text is therefore cleaned with `scrub` and then shortened, before your code can log it. You do not have to call anything.

| `scrub` removes | Example |
| --- | --- |
| Whatever follows `Bearer` or `Basic` | `Bearer abc123` |
| Keys with a known beginning | `sk-`, `ghp_`, `xoxb-`, `AIza`, `AKIA` and others |
| The value of a parameter whose name says it is secret | `api_key=`, `token=`, `password=` |
| A password inside an address | `https://user:password@host` |
| Long runs of mixed letters and digits | 32 characters or more |

Ordinary messages such as "model not found" stay readable, because you need them to fix the problem.

Use `scrub` yourself for text that comes from anywhere else, such as an error from your own tool:

```rust,ignore
let error = "could not connect to https://reports:hunter2@files.example.com/daily";
println!("{}", polarstrike_agentic::secret::scrub(error));
```

## What this does not do

* **It is not a guarantee.** A password that looks like an ordinary word survives the cleaning. The real protection is the `SecretString`, which never reaches the text in the first place.
* **Some keys contain a slash.** The text is read in pieces that end at `/`, so a long key with slashes may be measured as several short ones and stay. Removing every piece with a slash would also remove file paths and model names from your errors.
* **It does not clear memory.** A copy of your process's memory can still contain the key. If that matters to you, hold the key in a type that clears itself and pass it on as late as you can.
* **It does not store keys.** The framework takes a key that is ready to use. Where it comes from, and when it changes, is up to your own secret store.

## Next steps

* [Connect a model](../models/providers.md)
* [Keep a record of every step](../operate/records.md)
* [Security model](security-model.md)
