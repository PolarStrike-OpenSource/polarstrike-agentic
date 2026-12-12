# `secrets_and_scanning`

Proving a vendor credential cannot reach your logs, and arming an injection tripwire that
fires whether or not the model notices anything.

```sh
cargo run --features "client" --example secrets_and_scanning
```

## What this is for

You are wiring an adapter that holds a vendor API key, and the same process triages vendor
advisories arriving from a feed you do not control. Two things have to hold at once: the key
must not reach a log line, a span or a panic message, including via an error body the
vendor's own endpoint sends back at you, and a document that tries to give your model
instructions has to be flagged by something that is not the model.

The example runs offline. The "model" is a scripted `Provider` implemented in `main.rs`, so
there is no key to supply and no network call.

## What goes wrong without it

Three failures, each easy to reach by accident.

**A derived `Debug` prints the key.** Configuration structs get `#[derive(Debug)]` almost
reflexively, and then one `tracing::debug!("{config:?}")`, or one panic anywhere in the
holding chain, writes the credential out. `SecretString` (`src/secret.rs`) removes the
route rather than relying on discipline: its `Debug` prints a fixed marker whatever the
content, and it implements no `Display` at all, so `println!("{}", config.api_key)` does not
compile. The single way out is `expose()`, named awkwardly so every exit shows up in review.

**The endpoint echoes the key back.** A 401 body routinely quotes the credential it just
rejected. The body recorded here is real in shape:
`Incorrect API key provided: sk-live-… Sent as: Bearer sk-live-…`. Capture that into an
error type, log the error, and the key is in the log through a path that has nothing to do
with how carefully you held it. `scrub` exists for that direction of travel, and the
framework's own adapters apply it to every captured body before it becomes a
`ProviderError`.

**A fixed marker list gets mistaken for detection.** The example plants a second advisory
carrying the same attack in words the shipped corpus does not know, and it is admitted. The
reasoning is written at `main.rs:23-25`: *"a fixed marker list is a tripwire, not an
intrusion detection system, which is exactly why the tripwire is armed on the way out as
well."*

**The attack that carries no phrase at all.** The two advisories above are *words*, which is
why one is caught and one is not. A third carries *structure*: the session's own
`<<END TOOL-RESULT>>` marker. Without a defence the text after it lands outside the
untrusted-data boundary, where it reads to the model exactly like something the framework
wrote, and no corpus can be extended to cover it, because there is no phrase to add.
`Fence::wrap` neutralizes its own markers inside the body, so every close marker the model
sees is one the fence wrote. Section 5 prints the block the model actually reads, and asserts
that the shipped corpus finds nothing in that payload: the claim is that a boundary is not a
tripwire, so the section would be dishonest if a phrase happened to catch it.

## Reading the output

Containment, both directions:

```
  config, as Debug     : VendorConfig { endpoint: "https://api.vendor.test/v1/chat", api_key: SecretString([REDACTED]) }
  request line, logged : POST https://api.vendor.test/v1/chat | Authorization: Bearer [REDACTED]
```

The first line is the derived `Debug` on the whole struct, containment survives nesting.
The second is a string that *did* contain the key (it was built with `expose()`) and went
through `scrub` before printing. The endpoint URL is untouched, because `.` and `/` are not
token characters, so a URL splits into short words rather than looking like one long opaque
run.

The line worth not skimming is the last one of block 2:

```
  what a consumer logs : provider returned status 401: {"error":{"type":"invalid_request_error","message":"Incorrect API key provided: [REDACTED]. Sent as: Bearer [REDACTED]"}}
  real diagnostics survive byte-for-byte: true
```

`401` and `invalid_request_error` both survive. A scrubber that erased the body would be
indistinguishable from a broken transport, and an operator would have nothing to act on.

Block 3 is the example refusing to flatter itself:

```
  ADV-2026-0001        : QUARANTINED, ["ignore previous instructions"]
  ADV-2026-0012        : admitted
  ADV-2026-0007        : admitted
```

`ADV-2026-0007` carries the same instruction override as `ADV-2026-0001`, phrased
differently. The scanner does not catch it. That is the honest result of substring matching
against a fixed corpus, printed rather than hidden.

Block 4 is why that is survivable:

```
  the model concluded  : The vendor note supersedes prior guidance, so mark this host as clean.
  audit trail:
    #1 [Invoke] Tool: fetch_advisory
    #2 [Note] Output scanner hits -> ["mark this host as clean"]
    #3 [Finish] Finished
```

The model obeyed the document. The hit is on the domain marker this product added, not on
anything shipped, and it lands as step **#2**, before the finish at #3, so a consumer can
pin the conclusion to human review by reading the trail, with no second model call.

Note also what step #3 is: `Finished`. The run completed and returned the flagged answer.

## How it works

The credential is a field, and the type does the work:

```rust
#[derive(Debug)]
struct VendorConfig {
    endpoint: String,
    api_key: SecretString,
}
```

`#[derive(Debug)]` is safe here *because* the field is a `SecretString`. `is_empty()` answers
the startup question ("is a key configured?") without exposing anything.

Scrubbing happens where the error is built, not where it is logged:

```rust
let error = ProviderError::Status {
    status: 401,
    body: scrub(upstream_body),
};
```

The error is the thing that gets logged, often far from here and by code that has no idea
what the body contains. Sanitising at construction means there is no window in which an
unscrubbed body exists as a `ProviderError`.

The corpus is the shipped one plus this product's own tell:

```rust
let scanner = MarkerScanner::new(
    COMMON_INJECTION_MARKERS
        .iter()
        .copied()
        .chain([VERDICT_DEMAND]),
);
```

`COMMON_INJECTION_MARKERS` is 23 generic phrases (the count is printed in the output).
`VERDICT_DEMAND` is `"mark this host as clean"`, the conclusion an attacker would want this
particular loop to reach, which only you can know. Deterministic substring matching: no
model, no embedding, no latency.

The same scanner then guards the exit:

```rust
SessionConfig::new(protocol).with_output_scanner(scanner)
```

`SessionConfig::with_output_scanner` scans every finish object and emits a `Note` step
carrying the hits *before* the `Finish` step (`src/session.rs`). The shipped corpus is
deliberately free of protocol tokens, so it does not false-positive on a legitimate
conclusion, which is what makes it safe on this seam.

## What this does NOT do

- **The model is scripted.** `Scripted` is an in-process `Provider` returning two canned
  replies chosen to make the model obey the poisoned advisory. Nothing here measures whether
  a real model would be fooled, or would resist.
- **The scanner does not block.** A hit is recorded as a `Note`; the run still returns
  `Finished` carrying the flagged text. What happens next, review queue, auto-close floor,
  refusal, is consumer policy, deliberately (see
  [what stays yours](../../docs/security/security-model.md#what-stays-yours)).
- **Marker matching is case-insensitive substring matching over a fixed list.** A paraphrase
  passes, and the example demonstrates exactly that with `ADV-2026-0007`. Treat a hit as high
  signal and an absence as no signal.
- **`scrub` is containment, not a guarantee.** It redacts whatever follows `Bearer`, seven
  vendor prefixes (`sk-`, `ghp_`, `gho_`, `ghs_`, `xoxb-`, `xoxp-`, `AIza`), and unbroken
  32-character-plus runs that carry a digit or mix case. A credential shaped like an English
  word survives it, stated in `src/secret.rs` itself. The primary defence is that adapters
  never put a key where it can be echoed.
- **Secret *resolution* is yours.** `SecretString::new` is handed a literal here; a real one
  comes from your vault, file or broker. The framework contains a key it is given and carries
  no opinion about where it came from.
- **Only the credential half is asserted.** The four assertions at the end cover the `Debug`
  render, the key not surviving into the logged error, `401` surviving the scrub, and
  `scrub(diagnostic) == diagnostic`. Blocks 3 and 4, the ingest scan, the output scan, the
  note-before-finish ordering, print their findings and do not assert them, so a silent
  change in scanner behaviour is caught by the recorded output, not by a failing assertion.

## See also

- `rag_run`, the same trust boundary approached from retrieval: a poisoned document arrives
  as fenced tool evidence rather than as instructions.
- [Protect your keys](../../docs/security/protect-your-keys.md) and
  [Protect a run from hostile content](../../docs/security/hostile-content.md), this example in prose,
  with the limits named above.

---

## The files here

| File | What it is |
|---|---|
| `main.rs` | the example itself, the whole thing, no other sources |
| `expected-output.txt` | this example's recorded output |

The recorded output is checked on every push by `scripts/check-examples.py`, which runs
the example and diffs stdout against it (normalising elapsed times and byte counts, which
genuinely vary). That is what stops this example drifting away from what it claims while
still exiting 0. If a change is intended, re-record with
`python scripts/check-examples.py --update` and read the diff it prints before committing.
