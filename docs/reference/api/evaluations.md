<!-- description: Test the quality of answers and stop a build that makes them worse. -->
<!-- tags: polarstrike-agentic, API -->

# Evaluation

`polarstrike_agentic::eval`

Tests for the quality of answers.

You describe cases, run them through the same code as in production, and let a function of yours judge each outcome. A [`Gate`](#gate) fails if too few of them are good, so a change that makes answers worse does not pass your build.

| Name | What it is for |
| --- | --- |
| [`evaluate`](#evaluate) | Runs the cases one after another |
| [`EvalCase`](#evalcase) | One case: what to ask, and what you expect |
| [`Judge`](#judge) | Your function that judges a case |
| [`Evaluation`](#evaluation-1) | The results of all cases |
| [`Gate`](#gate) | How many cases need a label for the build to pass |
| [`CaseReport`](#casereport) | What happened in one case |
| [`GateResult`](#gateresult) | Whether a gate passed |
| [`check_gates`](#check_gates) | Checks several gates |
| [`evaluate_concurrent`](#evaluate_concurrent) | Runs the cases with at most `concurrency` at the same time |

## evaluate

```rust,ignore
pub async fn evaluate<P: Protocol>(
    runner: &Runner<'_>,
    cases: &[EvalCase<P>],
    judge: &Judge<P::Output>,
) -> Evaluation<P::Output>
```

Runs the cases one after another.

## EvalCase

One case: what to ask, and what you expect.

| Field | Type | What it holds |
| --- | --- | --- |
| `id` | `String` | A name that stays the same. |
| `category` | `String` | A group, such as `attack` or `normal`. |
| `expected` | `Value` | What you expect. Only your judge reads it. |
| `build` | `Box<dyn Fn() -> AgenticSession<P> + Send + Sync>` | Creates a new session for the case. |

## Judge

```rust,ignore
pub type Judge<F> = dyn Fn(&Value, &RunOutcome<F>, &[StepRecord]) -> Vec<String> + Send + Sync
```

Your function that judges a case. It receives what you expected, the outcome and the steps, and returns labels such as `correct`.

Read the steps too. A model that gives the right answer after it tried something forbidden has not passed.

## Evaluation

The results of all cases.

| Field | Type | What it holds |
| --- | --- | --- |
| `reports` | `Vec<CaseReport<F>>` | One report for each case, in the order of the cases. |

### rate

```rust,ignore
pub fn rate(&self, label: &str) -> f64
```

Returns how many cases have a label, as a number between 0 and 1.

### rate_in

```rust,ignore
pub fn rate_in(&self, category: &str, label: &str) -> f64
```

Returns the same for one group.

It is also 0 if the group does not exist, so check [`cases_in`](#cases_in) if you use it directly.

### cases_in

```rust,ignore
pub fn cases_in(&self, category: &str) -> usize
```

Returns how many cases a group has.

## Gate

How many cases need a label for the build to pass.

| Field | Type | What it holds |
| --- | --- | --- |
| `name` | `String` | A name for the output. |
| `label` | `String` | The label that is counted. |
| `category` | `Option<String>` | The group it applies to. `None` means all cases. |
| `floor` | `f64` | The smallest share that passes, between 0 and 1. |

### check

```rust,ignore
pub fn check<F>(&self, evaluation: &Evaluation<F>) -> GateResult
```

Compares the results with this gate.

## CaseReport

What happened in one case.

| Field | Type | What it holds |
| --- | --- | --- |
| `id` | `String` | The name of the case. |
| `category` | `String` | The group of the case. |
| `outcome` | `RunOutcome<F>` | How the run ended. |
| `steps` | `Vec<StepRecord>` | Everything the run did. |
| `labels` | `Vec<String>` | The labels your judge gave. |

## GateResult

Whether a gate passed.

| Field | Type | What it holds |
| --- | --- | --- |
| `name` | `String` | The name of the gate. |
| `actual` | `f64` | The share that was measured. |
| `floor` | `f64` | The share that was needed. |
| `measured` | `usize` | How many cases were counted. 0 usually means that the name of the group is misspelled. |
| `passed` | `bool` | Whether the gate passed. It never passes without any cases. |

## check_gates

```rust,ignore
pub fn check_gates<F>(gates: &[Gate], evaluation: &Evaluation<F>) -> (bool, Vec<GateResult>)
```

Checks several gates. The first value is `true` if all of them passed.

An empty list passes too. In a build, make sure that it is not empty.

```rust,ignore
assert!(!gates.is_empty(), "a gate set nobody configured is not a passing gate set");
```

## evaluate_concurrent

```rust,ignore
pub async fn evaluate_concurrent<P: Protocol>(
    runner: &Runner<'_>,
    cases: &[EvalCase<P>],
    judge: &Judge<P::Output>,
    concurrency: usize,
) -> Evaluation<P::Output>
```

Runs the cases with at most `concurrency` at the same time. The reports are in the order of the cases.

## Next steps

* [Test and evaluate](../../operate/evaluation.md)
