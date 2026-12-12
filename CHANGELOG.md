# Changelog

All notable changes to this crate are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Two section names here are not Keep a Changelog's six. `Migration` collects the before/after
tables `STABILITY.md` §7 requires for a break with no compatible shim, and `Known gap` states
something a release does *not* do. Both were worth keeping, so this note exists instead, a
format claim that quietly did not hold is the same defect as any other unchecked claim.

## [Unreleased]

Nothing yet.

## [1.0.1], 2026-12-12

No change to the API, to stored data or to what a run does.

### Changed

- **The documentation is new.** `docs/` now holds one complete set of guides, from the first
  run to production, with a page for each task, and a generated API reference. The old
  chapters are gone, and everything they taught has a place in the new pages.
- **Every public item is explained again, in plain words.** docs.rs, your editor and
  `docs/reference/api/` show the same text. `scripts/api-reference.py` writes those pages from
  the source, and `--check` fails if they differ.

### Added

- `scripts/check-links.py` checks every relative link and heading in the documentation.

### Fixed

- The documentation builds on docs.rs again. It failed there because the crate asked for a
  rustdoc feature that the current nightly no longer has.

## [1.0.0], 2026-12-05

Initial public release.

### Added

- **A sans-IO agentic kernel.** `AgenticSession` is a state machine with no IO: the driver
  performs the calls and feeds results back, so a run is deterministic, testable without a
  network, and can be paused, checkpointed, resumed, or moved between processes mid-run.
- **A BSP graph runtime.** `GraphSession` and `GraphRunner` run nodes in super-steps with
  cycles, conditional edges, subgraphs, and per-node budgets, driving nested agentic runs.
- **Provenance-typed prompts.** Every piece of content carries a `Provenance`, and anything
  an adversary may have authored is fenced before it reaches the model. The fence neutralizes
  its own markers, so evidence cannot close it early and continue outside it.
- **Schema-validated conclusions.** A `FinishSpec` defines what finishing means; a run cannot
  conclude without producing a value that validates against it.
- **An allow-listed typed tool registry**, closed by default, with per-tool effect opt-in,
  carried authority rather than model-claimed authority, and idempotency keys.
- **Hard budgets.** Token, cost, wall-clock, and round ceilings, plus a `SpendLedger` seam
  consulted before *every* model call, including the first, so a caller already over its
  limit never makes one.
- **Durable step records.** Every model round, tool call, and decision is recorded with a
  hash-chained audit trail; a persistence failure fails the run rather than proceeding
  unrecorded.
- **Four provider adapters**, OpenAI-compatible, Azure OpenAI, Anthropic native, Gemini
  native, plus composable decorators for retry, fallback, response caching, and rate
  limiting, each of which forwards the whole `Provider` trait.
- **MCP client** with admission control: a server's tools are discovered, sanitized, bounded,
  and become callable only by exact name.
- **Memory, retrieval, and embeddings** with realm-scoped recall, and context compaction that
  preserves the pinned head and the recent tail.
- **26 runnable examples**, 24 of which run offline and are diffed against recorded output.
- **TLS that works by default and can be swapped.** The default `tls-ring` feature supplies
  a TLS crypto provider (ring). For a deployment that must use a specific provider, such as
  a FIPS-validated one, depend with `default-features = false, features = ["client"]` and
  install the provider once at startup. A missing provider is an error naming both fixes,
  never a panic.

### Security

- The tool allow-list is closed; a name the catalog never advertised is refused, not run.
- `Provenance::Evidence` is fenced, and **cannot close the fence it is wrapped in**.
- A tool definition arriving from an MCP server cannot address the model through the catalog.
- Credentials live in `SecretString`, are redacted by `Debug`, and are scrubbed from every
  error body and transport error before it reaches a log.
- Attachments are refused on system messages and bounded in size, per wire.
- 16 numbered defences in `docs/security-model.md`, each held down by a bait in
  `scripts/prove-guarantees.py`.
- `#![forbid(unsafe_code)]`.
- **`rustls` 0.23.46 is the minimum**, which keeps an application's TLS stack off the
  releases with published advisories (RUSTSEC-2026-0285, RUSTSEC-2026-0346,
  RUSTSEC-2026-0348, RUSTSEC-2026-0349).

### Known gap

- **The Anthropic and Gemini *native* wires have not been exercised against a live vendor.**
  Their request shapes are tested over a real socket against a mock server, and their response
  parsing is checked against the vendors' published schemas, but no real endpoint has
  answered them. The OpenAI-compatible adapter *has* been driven end to end against a live
  local model (`cargo run --example live_validation`, `--example live_advanced`).
- **No published version precedes this one**, so `STABILITY.md`'s promises are a baseline
  rather than a track record.

