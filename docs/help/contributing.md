<!-- description: Where to ask, how to report a problem, and how to send a change that can be merged. -->
<!-- tags: polarstrike-agentic, Community -->

# Get help and contribute

The crate is developed in the open at [PolarStrike-OpenSource/polarstrike-agentic](https://github.com/PolarStrike-OpenSource/polarstrike-agentic).

## Choose the right place

| You want to | Go to |
| --- | --- |
| Ask a question or report a bug | [Issues](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/issues) |
| Report a vulnerability | [Private report](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/security), never an issue |
| Look up a function | [API reference](../reference/api/README.md), or [docs.rs](https://docs.rs/polarstrike-agentic) |
| See what changed | [Changelog](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/blob/main/CHANGELOG.md) |
| Correct these pages | [Documentation repository](https://github.com/PolarStrike-OpenSource/polarstrike-agentic-documentation) |

## Report a bug

Include the version of the crate, your Rust version, the provider and model, and the shortest program that shows the problem. A [scripted provider](../get-started/quickstart.md#run-it-without-a-model) with the model's real reply makes it something everyone can run.

## Propose a change

Open an issue before you write a larger change, so the direction is agreed first. The project does not accept a change that:

* Lets the core reach the network, or adds a dependency to it without a very good reason.
* Lets untrusted content into a prompt without its boundary.
* Lets a tool act with more authority than its caller.
* Makes limits or records optional.
* Uses `unsafe`.

## Check it before you send it

**In your clone**

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo test --no-default-features
python3 scripts/check-examples.py
```

The contributing guide in the repository lists the full set, including the check of the public API and of the security guarantees. A test for a security guarantee has to be seen failing before it counts.

Each example has a page next to its code and a file with the output it has to print. If you change what an example does, change all three.

For a change to these pages, run `python scripts/check-samples.py` in the documentation repository. It compiles every Rust sample and compares what the whole programs print with the page.

By sending a change you agree to license it under MIT and Apache 2.0, like the rest of the crate. The project follows the Rust code of conduct.

## Next steps

* [Examples](../reference/examples.md)
* [Versions and stability](../reference/stability.md)
* [Security model](../security/security-model.md)
