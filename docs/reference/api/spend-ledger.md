<!-- description: One budget for many runs. -->
<!-- tags: polarstrike-agentic, API -->

# Spend ledger

`polarstrike_agentic::ledger`

A limit that covers many runs, such as a budget for a customer or a month.

[`Bounds`](limits-and-prices.md#bounds) limit one run. A thousand runs of 5.00 each cost 5,000, and each of them stayed within its limit. A [`SpendLedger`](#spendledger) sees them all. It is asked before every model call, so a caller without money left never makes one.

This crate has no ledger for a database. Implement the trait over the one you have.

| Name | What it is for |
| --- | --- |
| [`SpendLedger`](#spendledger) | Counts what a caller spends over many runs, and decides whether the next model call may happen |
| [`LedgerVerdict`](#ledgerverdict) | The answer of a ledger |

## SpendLedger

Counts what a caller spends over many runs, and decides whether the next model call may happen.

### admit

```rust,ignore
async fn admit(&self, caller: &Caller, since_last_call: Usage) -> LedgerVerdict
```

Adds what was spent since the last call, and answers whether the model may be called.

It is called before every model call. The first time, the amount is zero. You get the difference and not the total, so you can add it to a balance as it is.

Decide what happens if your database does not answer. If you refuse, work stops. If you allow, nothing is limited until it is back.

You have to write it yourself.

### settle

```rust,ignore
async fn settle(&self, caller: &Caller, since_last_call: Usage)
```

Adds what was spent after the last call of [`admit`](#admit). It is called once when the run ends, however it ended.

By default it calls [`admit`](#admit) and ignores the answer. Write your own if closing a run is different, for example because you release a reservation.

It has a default, so you can leave it out.

## LedgerVerdict

The answer of a ledger.

| Case | What it means |
| --- | --- |
| `Allow` | The run may call the model. |
| `Deny { reason }` | The run has to stop. It ends with [`StopReason::LedgerDenied`](limits-and-prices.md#stopreason). |

| Field | Type | What it holds |
| --- | --- | --- |
| `Deny.reason` | `String` | Why, in words for the person who reads the record. Name the limit and its value. |

### deny

```rust,ignore
pub fn deny(reason: impl Into<String>) -> LedgerVerdict
```

Creates a refusal with a reason.

### is_allowed

```rust,ignore
pub const fn is_allowed(&self) -> bool
```

Returns `true` for `Allow`.

## Next steps

* [Control spending](../../running/spending.md)
