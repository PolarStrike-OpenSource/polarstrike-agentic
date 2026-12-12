# Contributing

Thanks for considering a contribution. This crate holds an unusually strict bar
because its consumers run it against hostile input under audit obligations.

## Ground rules

1. **The kernel stays sans-IO.** Nothing under the featureless build may touch the
   network, the clock beyond `std::time`, or an async runtime. IO lives behind the
   `client` feature.
2. **The kernel stays dependency-light.** `serde`, `serde_json`, `thiserror`, adding
   a kernel dependency needs a very good story.
3. **Trust boundaries are non-negotiable.** Untrusted content enters prompts fenced;
   model output only ever *requests* actions the consumer allow-listed; a tool never
   runs with more authority than its `Caller`; budgets cannot be optional; a run that
   cannot record its trail does not continue. PRs that soften any of these will be
   declined regardless of convenience gained.
4. **No unsafe.** The crate is `#![forbid(unsafe_code)]`.
5. **Every public item is documented** (`#![deny(missing_docs)]`), fallible functions
   carry `# Errors` sections, and panicking constructors carry `# Panics`.
6. **Coverage is ratcheted, and tests must be able to fail.** The gate
   (`--fail-under-lines 97.7`) sits just under the measured figure, so coverage cannot
   drift down. Raise it when the real number rises; never lower it to make a build pass.
   A test that executes a line without asserting anything real is worse than no test: it
   makes the gate lie. If a line is genuinely unreachable, say so in a comment where it
   lives; `scripts/coverage-split.py` classifies every line `--show-missing-lines` enumerates, and
   the library ones that remain are each defensive or provably unreachable.
7. **A security test is not evidence until it has been seen to fail.** Anything added to
   `tests/security_invariants.rs` must be checked against a deliberately injected
   violation. Two invariants in that file were once green while guarding nothing, and only
   a bait-injection run found it.

## The gate (run before pushing)

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features

# The kernel must build AND pass alone, not merely type-check. `cargo test` builds the
# unit tests, the kernel-clean integration suites and the examples in the shape an
# embedder compiles them in, then runs them.
cargo test --no-default-features

# The two feature pairings --all-features can never see: `tracing` does not imply
# `client`, and `schema` implies `client` but excludes `tracing`.
cargo check --all-targets --no-default-features --features tracing
cargo check --all-targets --no-default-features --features schema

# The FIPS shape: `client` without `tls-ring`. The application installs its own TLS provider,
# and when it has not, building an adapter's HTTP client must be an error, never a panic.
cargo test --no-default-features --features client --lib no_tls_provider

cargo llvm-cov --all-features --fail-under-lines 97.7 --show-missing-lines
cargo deny --all-features check     # advisories, licences, banned crates, sources
cargo audit --deny warnings
RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps

# The DEFAULT build resolves a third link graph, and it is the one that was missing here:
# a link into an OPTIONAL module (`mcp`, `schema`) exists under --all-features and dangles
# in this one. Three such links shipped before anyone ran it.
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps

# Kernel-only rustdoc resolves a different link graph again: an intra-doc link from a kernel
# module into a client-gated item exists under --all-features and dangles here.
RUSTDOCFLAGS="-D warnings" cargo doc --no-default-features --no-deps

# The two Python gates. The first runs every offline example and diffs it against its
# recorded output; the second breaks each security guarantee on purpose and requires the
# tests that name it to FAIL, then restores the tree and proves the restore was exact.
python3 scripts/check-examples.py

# Every `Type::method(..)` in a shipped sample is called with an argument count the API
# actually takes. `tests/docs_are_current.rs` already requires the method to EXIST in
# api/public-api.txt; it deliberately does not check signatures, so a method that gained or
# lost a parameter goes on being documented with the old call shape. Compiling the samples
# would catch it and is declined -- these files render on GitHub, where rustdoc's hidden
# setup lines are visible clutter -- so this is the half reachable without changing how a
# single line renders. It reports zero today: a regression gate, not a backlog.
python3 scripts/check-doc-arity.py

# The API pages in docs/reference/api are written from the comments in the source. Change the
# comment, then run this without --check.
python3 scripts/api-reference.py --check

# Every relative link and heading in the documentation exists.
python3 scripts/check-links.py

python3 scripts/prove-guarantees.py

# The cheap half of the harness, in a tenth of a second: does every bait still point at a
# line that exists, exactly once? A bait whose anchor has drifted proves nothing, and the
# full run is the only other thing that says so - half an hour later. Four anchors went stale in
# a single day's work here; two of them from rustfmt reflowing a line after an unrelated
# change. Run this one on every commit; it needs no build and edits nothing, so unlike every
# other gate here it also runs on a dirty tree.
python3 scripts/prove-guarantees.py --check-anchors

# The other cheap half: does every bait's test filter select anything at all? A filter that
# matches nothing exits 0, which is byte-identical to a suite that ran and stayed green -- so
# the bait proves nothing and reports the guarantee unguarded. One `--list` answers it for
# every bait at once. It found one on its first run: a filter naming a test that had been
# renamed, silently proving nothing for as long as it existed.
python3 scripts/prove-guarantees.py --check-filters

# The third cheap check, and the one that backs the strongest sentence in the security model:
# is every numbered defence in docs/security/security-model.md held down by at least one bait? A bait
# carries `defence=N` when it maps to one. It reads the list out of the document rather than
# hard-coding sixteen, because a seventeenth defence added there is exactly the case where
# "each of these sixteen defenses has a test" silently stops being true.
python3 scripts/prove-guarantees.py --check-defences

# And the harness's own verdicts. Every result it prints is decided by two pure functions --
# one separates PROVEN from NO BUILD, the other separates NO BUILD from TOOLCHAIN -- and
# neither had a test until both had already printed a wrong verdict that was believed. This
# checks them against recorded cargo output. It runs unconditionally before the slow pass
# too, so this line is for running it alone.
python3 scripts/prove-guarantees.py --self-test

# Iterating on ONE bait, rather than waiting out the set:
#   --only "<substring of the bait name>"   proves just that one
#   --shard I/N                             splits the set across N machines
# Shards are for separate machines. Run concurrently on one they share a target directory and
# compete for memory until some builds die, which reads as a broken bait rather than a busy
# machine -- two guarantees were reported unproven that way.

# What is actually uncovered, split into the half that can be acted on and the half that
# cannot. Read this rather than the percentage - see README, "Testing and coverage".
python3 scripts/coverage-split.py
```

**Check the exit code, not the output.** `cargo doc` failures are *errors* here, because
`lib.rs` denies the rustdoc link lints, grepping the output for `warning:` reports a broken
doc build as clean, which is how three dangling links got in.

Run the gate with `RUSTFLAGS="-D warnings"` exported, so a warning fails it as it would in
review. Nothing runs these checks on push; they are run locally, before a change lands.

## Before a release

Three more checks, each needing another toolchain or a full package build, run before a
version is tagged:

```bash
# The committed public surface still matches the code, and features are additive (every
# kernel item also exists under --all-features). Needs a nightly toolchain and
# `cargo install cargo-public-api`. `--update` rewrites the baseline after an intended change.
python3 scripts/check-public-api.py

# Everything the crate ships, tests and examples included, builds on the MSRV.
cargo +1.88 check --all-features --all-targets

# The crate packages, and the package builds from its own sources.
cargo package && cargo package --list
```

## Testing a transport

Provider adapters are tested against a **real HTTP server on a real socket**
(`src/testing.rs`, test-only), not only through their pure parse helpers, because the
failures that matter live in the parts a pure test skips: which header carried the key,
whether `Retry-After` was read before the body was consumed, what a mid-stream
disconnect does. Use `MockServer` / `MockResponse`; do not add a mock-HTTP dependency
(a test-only dependency is still a dependency a supply-chain audit must reason about).

## Adding a provider adapter

- A genuinely different wire shape gets a native adapter module with **pure, unit-
  tested parse functions** (see `provider/gemini.rs` for the template).
- An OpenAI-compatible endpoint gets a one-line preset in `provider/known.rs` with its
  URL pinned in the preset test, not a new adapter.
- Adapters move bytes: no prompting logic, no retries beyond transport-level (wrap
  with `RetryProvider` instead), report usage honestly, map failures to
  `Transport`/`Status`/`Malformed`.

## Changing the documentation

`docs/` is the one source. The documentation website shows a copy of it, which is made by a
script in the documentation repository, so a change there would be lost.

- Write for somebody who wants to get something done: what it is for, an example, how it
  works, and the limits. Short sentences and everyday words.
- A new page needs a description on its first line and an entry in `docs/SUMMARY.md`.
- Never edit `docs/reference/api/`. Change the comment in the source and run
  `python3 scripts/api-reference.py`.

## Changelog

User-visible changes add an entry under `[Unreleased]` in `CHANGELOG.md` following
Keep-a-Changelog categories. Breaking changes must include a migration note.
