<!-- description: What stays the same across 1.x, what can change in any version, and how to update without surprises. -->
<!-- tags: polarstrike-agentic, Reference, Versions -->

# Versions and stability

The current version is 1.0.1. The crate follows semantic versioning: a change that breaks your code or your stored data needs a 2.0.

## What stays the same in 1.x

| Promise | Why it matters |
| --- | --- |
| Public items are not removed or changed | Your code compiles after an update |
| Checkpoints, step records and bounds written today can be read by every later 1.x | A run that waits for approval survives an update |
| No security guarantee gets weaker | The [security model](../security/security-model.md) you reviewed stays true |
| Features only add | Turning one on does not change another |

## How each promise is checked

A promise nobody can check is a wish. Each of these runs before a release, and you can run it in a clone:

| Promise | What checks it |
| --- | --- |
| The public API | `scripts/check-public-api.py` compares it with the list in `api/public-api.txt` |
| Stored data | `tests/wire_compatibility.rs` compares the field names and loads data that older versions wrote |
| Security guarantees | `tests/security_invariants.rs` tests them from outside, and [a script breaks each one](../security/check-the-guarantees.md) to see the test fail |
| The minimum Rust version | The whole crate is built with exactly that version |
| Features only add | The public API without features has to be a part of the one with all of them |

## The security guarantees it covers

These do not get weaker without a 2.0:

* Only tools you registered, or names you declared, can run.
* Content from outside is fenced and cannot close its fence.
* The description of a remote tool cannot speak to the model.
* A run cannot get around its limits for tokens, cost and time.
* Secrets cannot be printed.
* Replies from your cache never count as spending.
* A tool that panics does not end the run.
* A step of a workflow receives the identity of the run, never its permissions.
* When a gate stops a tool, none of the calls in that reply run.
* A specialist cannot cause effects that the lead did not allow.

A guarantee can be added, or made stricter, in any version. If that would refuse something that worked before, it waits for a 2.0 too.

## What can change in any version

* The wording of errors, stop reasons, repair messages and the generated system prompt. Match on variants, not on text.
* The output of `to_mermaid()` and `to_dot()`.
* Delays, the order in which parallel tools finish, and other timing.
* New variants in enums and new fields in records. Keep a `_` arm, and ignore fields you do not know.
* What a model does with a prompt. That was never ours to promise.

The order in which you feed tool results back is not free. It is the order of the calls, whatever finished first. See [Drive the loop yourself](../running/drive-the-loop.md#what-each-turn-asks-of-you).

## Rust version

The minimum is Rust 1.88. Raising it is a minor version, never a patch, and is listed in the changelog.

## Deprecation

Where it is possible, an item is first marked as deprecated with the name of its replacement, and stays for at least one minor version. Where it is not, the changelog has a table with the code before and after.

## Update

**Terminal**

```sh
cargo update -p polarstrike-agentic
```

Read the [changelog](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/blob/main/CHANGELOG.md) first, then run your tests and your [evaluation](../operate/evaluation.md). The generated prompt can change between versions, and a model may react to it.

## Supported versions

Fixes go into the latest 1.x version. Today that is 1.0.

## Next steps

* [Feature flags](feature-flags.md)
* [Get help and contribute](../help/contributing.md)
