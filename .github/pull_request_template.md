**What this changes, and why**

**Checks**

- [ ] `cargo test --all-features` and `cargo test --no-default-features`
- [ ] `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --all -- --check`

If you touched the **public API**, regenerate the baseline in this pull request, so the change
is reviewed as a diff:

```
python3 scripts/check-public-api.py --update
```

A removed or changed line there is a breaking change: it belongs in `CHANGELOG.md` under
**Changed** with a migration note (see [`STABILITY.md`](../STABILITY.md)).

If you touched a **serialized type**, `tests/wire_compatibility.rs` guards consumers' stored
data. If you touched a **security guarantee**, add it to `scripts/prove-guarantees.py` so it is
proven enforced rather than asserted.
