# Security Policy

This is a security-first framework: its reason to exist is running autonomous AI
against hostile input. Security reports are treated as the highest-priority class of
issue.

## Reporting a vulnerability

**Do not open a public issue for a vulnerability.** Use GitHub's private vulnerability
reporting on this repository (Security → Report a vulnerability). You will receive an
acknowledgement within 72 hours and a triage verdict within 7 days. Coordinated
disclosure is honored: we will not publish details before a fix ships, and credit is
given unless you ask otherwise.

## What counts as a vulnerability here

Beyond memory safety and dependency issues, this crate treats **trust-boundary
failures as vulnerabilities**, including:

- Untrusted (fenced) content influencing the loop other than as data, e.g. a tool
  result that can alter protocol parsing, escape its fence, or forge a step record.
- A path by which a session produces an outcome that bypassed `FinishSpec::validate`.
- A path by which budgets (`Bounds`) can be laundered, e.g. a checkpoint/resume
  sequence that resets consumed wall clock, step counts, or accrued tokens/cost.
- **The registry dispatching a name the consumer never granted**, a tool that is
  neither registered nor inside a `with_fallback` scope, or an `Effectful` tool without
  the explicit opt-in. This includes any parser path that mints a tool name out of model
  output.
- **A tool running with more authority than its `Caller`**, a declared
  `required_permissions` not enforced, or a tool able to read tenancy from
  model-supplied input in a way the framework presents as trusted.
- **An `Idempotency::Once` effect landing twice for the same `(run, tool, input)`**, no
  slot reserved before execution, a slot released after a failure the tool never declared
  effect-free, or a concurrent duplicate admitted while the first attempt is still running.
- **A credential reaching a log**, an API key rendered by any `Debug`/`Display` path,
  or an upstream error body carrying credential-shaped material past `secret::scrub`.
- A recorder failure that does **not** stop the run (audit-first violation).
- Panics reachable from hostile model output or hostile tool results (the robustness
  suite's contract).

## Scope notes

- API keys are held in `SecretString`: no `Display`, and a fixed redaction marker for
  `Debug`. Key *storage and rotation* remain the consumer's responsibility, the crate
  deliberately has no secret-store integration, and takes a ready key rather than a
  vault reference.
- `secret::scrub` is a containment layer over upstream error bodies, not a guarantee: a
  credential shaped like an English word survives it. A bypass of the *mechanism* (a
  vendor-prefixed key or a long opaque run reaching a caller unredacted) is a
  vulnerability; a bypass of the *heuristic* is a hardening suggestion.
- `MarkerScanner` is a deterministic tripwire, not a classifier; bypasses of the
  *default* marker list are hardening suggestions, not vulnerabilities, bypasses of
  the *mechanism* (a marker present but not detected) are vulnerabilities.
- The `Idempotency::Once` guarantee is on the **effect, not the attempt**, and it is tracked
  per run, in memory. The registry reserves the `(run, tool, input)` slot *before* invoking,
  so an exact repeat, including a concurrent one, is refused and does not run. It releases
  that slot again only when the first attempt provably touched nothing: the tool rejected the
  model's input (`ToolError::invalid_input`), or declared its own failure clean
  (`ToolError::retryable`). An unmarked failure or a timeout keeps the slot burned. Denials
  *before* dispatch (unknown name, effectful posture, missing permission) never reserve a slot
  at all. The ledger is bounded by **refusal, never eviction**: at the per-run or tracked-run
  cap the next effectful call is refused with `ToolDenial::LedgerFull` rather than forgetting a
  fingerprint, so a full ledger fails closed, `ToolRegistry::forget_run` is the only thing
  that frees slots, and it re-opens the retired run's. So: a retry the tool itself unlocked,
  or one after `forget_run` retired a run, is expected behavior. A second *effect* after an
  unmarked failure, a timeout, or a concurrent duplicate is a vulnerability.
- Cost enforcement requires declared `Pricing`. With the default free pricing the
  accrued cost is zero and `max_cost_micros` never fires; that is documented behavior,
  not a bypass.

## Dependencies

`cargo deny` and `cargo audit` are part of the gate in `CONTRIBUTING.md`, so a dependency with
a known advisory fails it rather than shipping. Both answer the question *at the moment they run*, and
neither proposes a fix, so Dependabot opens the update as well, weekly, grouped, with
security updates separated from routine ones (`.github/dependabot.yml`).

An update is reviewed by the same gates a human change is: the public surface is compared
byte for byte against `api/public-api.txt`, and every guarantee is re-proven to fail when
broken. **An update whose checks have not run is an unreviewed update.**

## Supported versions

The latest minor of the current major receives fixes. `1.0.0` is the first published
version, so today that is `1.0.x` and nothing else. There is no earlier release to
support, and no supported version has ever been superseded.
