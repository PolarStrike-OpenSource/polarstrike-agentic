<!-- description: Run the tests, break each defense on purpose, and see for yourself that the tests notice. -->
<!-- tags: polarstrike-agentic, Security -->

# Check the guarantees yourself

A test that passes proves little. It may check the wrong thing, or something that can never fail. So the repository also contains a script that does the opposite: it breaks each guarantee on purpose and requires a test to fail.

You do not have to trust this page. You can repeat it.

## Run the tests

**In a clone of the repository**

```sh
git clone https://github.com/PolarStrike-OpenSource/polarstrike-agentic
cd polarstrike-agentic
cargo test --all-features
```

The tests need no model, no key and no network. These files are a good place to start reading:

| File | What it checks |
| --- | --- |
| `tests/security_invariants.rs` | The promises of the [security model](security-model.md) |
| `tests/hostile_provider.rs` | Providers that send broken, huge or hostile replies |
| `tests/properties.rs` | Rules that must hold for random input |
| `tests/concurrency.rs` | Many runs and calls at the same time |
| `tests/cancellation.rs` | Runs that are given up halfway |

## Break the guarantees

**The proof**

```sh
python3 scripts/prove-guarantees.py
```

For each of its 141 guarantees, the script changes the source so that the guarantee no longer holds, builds it, and runs the tests that claim to protect it. If they still pass, the script fails. Then it restores the file.

It needs Python, Git, about 3 GB of free disk space and a clone without changes of your own. Plan half an hour or more. If it is interrupted, the next run restores the files first.

| Faster checks | What they do |
| --- | --- |
| `--check-defences` | Confirms that each defense of the security model has at least one such test |
| `--check-anchors` | Confirms that each change still fits the current source |
| `--shard 1/4` | Runs one quarter, so four machines can share the work |

## What is protected by design

Two of them need no check while a run is going on, because the code has no place where they could fail:

* **Actions come only from the model's reply.** The code that reads actions is called in one place, on the reply of the model. Text from tools never reaches it.
* **A conclusion has always passed your check.** The only way to create the value inside `Finished` is your own `validate` function.

Both are still part of the script. It adds the kind of code that a well-meant change might add, and requires a test to object.

## An afternoon to decide

If you are judging whether to use the framework, this is enough to form your own opinion:

1. Run the tests.
2. Run [the examples](../reference/examples.md). Nearly all of them work without a model.
3. Read `tests/security_invariants.rs`. It names each promise in a sentence.
4. Run the proof while you do something else.
5. Write one tool and one conclusion of your own with the [Quickstart](../get-started/quickstart.md).

Then read [Decide if it fits](../get-started/use-cases.md) again. It also lists the reasons to choose something else.

## Next steps

* [Security model](security-model.md)
* [Examples](../reference/examples.md)
* [Get help and contribute](../help/contributing.md)
