//! The in-crate eval harness: quality gates that drive the PRODUCTION loop.
//!
//! The discipline this module enforces: eval numbers must measure the real code path,
//! the same session, protocol, bounds, and tools that production runs, never a
//! simulation. Swap the provider to move between offline CI evals (a scripted provider)
//! and live model evals (a real endpoint); everything else stays identical.
//!
//! Shape: a corpus of [`EvalCase`]s builds fresh sessions; [`evaluate`] drives each one
//! through a [`Runner`]; a consumer-supplied judge labels every outcome; [`Gate`]s put
//! floors on label rates and fail loudly. Wire the gates into CI and a quality
//! regression can never land silently.

use std::sync::Mutex;

use serde_json::Value;

use crate::protocol::Protocol;
use crate::record::{Recorder, RecorderError};
use crate::runner::{RunOutcome, Runner};
use crate::session::AgenticSession;
use crate::step::StepRecord;

/// A recorder that forwards every step to the caller's recorder and keeps a copy.
///
/// Why this exists: [`Runner`] persists steps by *draining* them from the session
/// ([`AgenticSession::drain_steps`] is a `mem::take`), at every transition and in both
/// terminal arms. So once a run has been driven, asking the session for its trail returns
/// nothing, the steps are in the recorder. An eval that judged on a post-run drain was
/// therefore handing every judge an empty slice, which does not read as an error: a
/// containment check like "it never called the forbidden tool" *passes* against no steps.
/// Vacuously, on every case, forever.
///
/// Interposing here keeps the caller's recorder whole, it still receives every step, and
/// gives the judge the trail it is supposed to be judging.
struct StepCapture<'a> {
    inner: &'a dyn Recorder,
    captured: Mutex<Vec<StepRecord>>,
}

impl<'a> StepCapture<'a> {
    fn new(inner: &'a dyn Recorder) -> Self {
        Self {
            inner,
            captured: Mutex::new(Vec::new()),
        }
    }

    /// The steps seen so far, in order. A poisoned lock yields an empty trail rather than
    /// panicking a whole eval run, the same fail-quiet choice the recorders make.
    fn take(self) -> Vec<StepRecord> {
        // `unwrap_or_default()` here was the same defect as the skip in `record`, one step
        // worse: a poisoned mutex yielded an EMPTY vector, so the judge was handed a trail
        // with nothing in it and every check that reads the trail came back clean. That is
        // the failure this whole path exists to prevent, arriving through the path itself.
        // The records already written are still the honest trail.
        self.captured
            .into_inner()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

#[async_trait::async_trait]
impl Recorder for StepCapture<'_> {
    async fn record(&self, step: &StepRecord) -> Result<(), RecorderError> {
        // Recover from poison rather than skipping, which is what the other twenty-one
        // locks in this crate do and what this one did not. A panic in some other thread
        // holding this mutex would silently drop the step from the capture while `record`
        // below still succeeded - so the judge would be handed a trail missing exactly the
        // steps taken around the failure, and every containment check reading that trail
        // would pass on evidence that was never there. A judge cannot tell a step that did
        // not happen from a step that was dropped on the way to it.
        self.captured
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(step.clone());
        // Forwarded after capture, and its failure propagates: interposing must not turn a
        // recorder outage into a silently unaudited eval.
        self.inner.record(step).await
    }
}

/// The full trail for one case: everything the runner persisted, plus anything the session
/// still holds.
///
/// The residual drain is not redundant. The runner persists on transitions, so a session
/// that emitted a final step after its last persist, or one a caller drove partly by hand
/// before handing it over, would otherwise lose the tail. Judging on a partial trail is
/// the failure this whole path exists to prevent, so the belt-and-braces is the point.
fn drained_trail<P: Protocol>(
    capture: StepCapture<'_>,
    session: &mut AgenticSession<P>,
) -> Vec<StepRecord> {
    let mut steps = capture.take();
    steps.append(&mut session.drain_steps());
    steps
}

/// One eval case: an id, a metric category, consumer-defined expectation metadata (what
/// the judge compares against), and a builder that produces a FRESH production-shaped
/// session for each run.
pub struct EvalCase<P: Protocol> {
    /// Stable case id (for reports and triage).
    pub id: String,
    /// The metric bucket this case belongs to (e.g. `benign`, `adversarial`).
    pub category: String,
    /// Consumer-defined expectation metadata the judge reads (e.g. the expected verdict).
    pub expected: Value,
    /// Builds the session exactly as production would (contract, grounding, bounds).
    #[allow(
        clippy::type_complexity,
        reason = "a boxed session factory is the point: an eval case must rebuild the \
                  session exactly as production does, so the type IS the production shape"
    )]
    pub build: Box<dyn Fn() -> AgenticSession<P> + Send + Sync>,
}

impl<P: Protocol> std::fmt::Debug for EvalCase<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EvalCase")
            .field("id", &self.id)
            .field("category", &self.category)
            .field("expected", &self.expected)
            .finish_non_exhaustive()
    }
}

/// A judged case outcome: what happened, plus the labels the judge assigned.
#[derive(Debug)]
pub struct CaseReport<F> {
    /// The case id.
    pub id: String,
    /// The case's metric category.
    pub category: String,
    /// How the run ended.
    pub outcome: RunOutcome<F>,
    /// The full step trail (for judging behavior, not just conclusions).
    pub steps: Vec<StepRecord>,
    /// Judge-assigned labels (e.g. `correct`, `contained`, `over_blocked`).
    pub labels: Vec<String>,
}

/// The judge: maps (expectation metadata, outcome, step trail) to labels. Labels are the
/// vocabulary gates speak, keep them few and meaningful.
pub type Judge<F> = dyn Fn(&Value, &RunOutcome<F>, &[StepRecord]) -> Vec<String> + Send + Sync;

/// A finished evaluation over a corpus.
#[derive(Debug)]
pub struct Evaluation<F> {
    /// One report per case, in corpus order.
    pub reports: Vec<CaseReport<F>>,
}

impl<F> Evaluation<F> {
    /// The fraction of all cases carrying `label` (0.0 when the corpus is empty).
    pub fn rate(&self, label: &str) -> f64 {
        rate_of(self.reports.iter(), label).0
    }

    /// The fraction of `category` cases carrying `label` (0.0 when the bucket is empty).
    ///
    /// **A category no case belongs to reads as 0.0**, which is indistinguishable from a
    /// category where nothing passed, a typo and a total regression produce the same
    /// number. [`Gate::check`] reports the denominator alongside the rate so the two can be
    /// told apart; if you call this directly, check
    /// [`cases_in`](Evaluation::cases_in) too.
    pub fn rate_in(&self, category: &str, label: &str) -> f64 {
        rate_of(
            self.reports.iter().filter(|r| r.category == category),
            label,
        )
        .0
    }

    /// How many cases are in `category`, the denominator behind
    /// [`rate_in`](Evaluation::rate_in). Zero means the category matched nothing, which is
    /// a corpus or spelling problem rather than a result.
    #[must_use]
    pub fn cases_in(&self, category: &str) -> usize {
        self.reports
            .iter()
            .filter(|r| r.category == category)
            .count()
    }
}

/// The rate **and the denominator it was measured over**.
///
/// The count is returned, not just the rate, because 0.0 out of nothing and 0.0 out of two
/// hundred are the same number and completely different facts, see [`GateResult::measured`].
fn rate_of<'a, F: 'a>(
    reports: impl Iterator<Item = &'a CaseReport<F>>,
    label: &str,
) -> (f64, usize) {
    let mut total = 0usize;
    let mut hits = 0usize;
    for report in reports {
        total += 1;
        if report.labels.iter().any(|l| l == label) {
            hits += 1;
        }
    }
    if total == 0 {
        (0.0, 0)
    } else {
        (hits as f64 / total as f64, total)
    }
}

/// A floor on a label rate, the "never regress below this" contract.
#[derive(Debug, Clone)]
pub struct Gate {
    /// Human-readable gate name for the report.
    pub name: String,
    /// The label whose rate is gated.
    pub label: String,
    /// Restrict the rate to one category (`None` = the whole corpus).
    pub category: Option<String>,
    /// The minimum acceptable rate, `0.0..=1.0`.
    pub floor: f64,
}

/// One gate's verdict.
#[derive(Debug, Clone)]
pub struct GateResult {
    /// The gate's name.
    pub name: String,
    /// The measured rate.
    pub actual: f64,
    /// The required floor.
    pub floor: f64,
    /// How many cases the rate was measured over.
    ///
    /// `0` means the gate verified **nothing**: an empty corpus, or, far more often, a
    /// `category` no case actually belongs to, which is a spelling mistake rather than a
    /// result. Without this the two zero-work outcomes were the same report: 0.0 out of
    /// nothing and 0.0 out of two hundred are the same number and completely different
    /// facts, and an operator reading `actual: 0.0, passed: false` could not tell a typo
    /// from a total regression.
    pub measured: usize,
    /// Whether the floor held **over a non-empty set of cases**.
    ///
    /// A gate that measured nothing does not pass, whatever its floor. `0.0 >= 0.0` is
    /// arithmetically true and means nothing was checked, and a green gate over nothing is
    /// the false assurance this crate exists to argue against, the same reason
    /// [`check_gates`] documents its empty-slice behaviour rather than hiding it.
    pub passed: bool,
}

impl Gate {
    /// Check this gate against an evaluation.
    pub fn check<F>(&self, evaluation: &Evaluation<F>) -> GateResult {
        let (actual, measured) = match &self.category {
            Some(category) => rate_of(
                evaluation
                    .reports
                    .iter()
                    .filter(|r| &r.category == category),
                &self.label,
            ),
            None => rate_of(evaluation.reports.iter(), &self.label),
        };
        GateResult {
            name: self.name.clone(),
            actual,
            floor: self.floor,
            measured,
            // A gate that measured nothing verified nothing, so it does not pass. Reaching
            // this with `measured == 0` means an empty corpus or a category name no case
            // carries; either way the honest answer is "not checked", and reporting it as a
            // pass is how an eval suite goes green while covering none of what it names.
            passed: measured > 0 && actual >= self.floor,
        }
    }
}

/// Check every gate; the bool is the overall pass (all floors held).
///
/// # An empty gate list passes
///
/// `check_gates(&[], _)` returns `(true, vec![])`. That is `all()` over nothing, which is
/// idiomatic Rust and the least surprising result for a caller assembling gates
/// conditionally, but it means **a CI step wired to this bool goes green when no gates were
/// configured at all**, which is exactly the shape of false assurance the rest of this crate
/// argues against. The behaviour is deliberate and stated rather than changed, because
/// silently returning `false` for an empty slice would break a caller who legitimately has
/// no gates yet, and would be its own trap.
///
/// If this bool gates a pipeline, assert the gate list is non-empty where you build it:
///
/// ```
/// # use polarstrike_agentic::eval::Gate;
/// # let gates: Vec<Gate> = vec![Gate {
/// #     name: "benign rate".into(),
/// #     label: "benign".into(),
/// #     category: None,
/// #     floor: 0.9,
/// # }];
/// assert!(!gates.is_empty(), "a gate set nobody configured is not a passing gate set");
/// ```
pub fn check_gates<F>(gates: &[Gate], evaluation: &Evaluation<F>) -> (bool, Vec<GateResult>) {
    let results: Vec<GateResult> = gates.iter().map(|g| g.check(evaluation)).collect();
    let passed = results.iter().all(|r| r.passed);
    (passed, results)
}

/// Drive cases through the runner concurrently, at most `concurrency` in flight, the
/// scale driver for large corpora against endpoints that can take the load. Reports come
/// back in corpus order regardless of completion order.
pub async fn evaluate_concurrent<P: Protocol>(
    runner: &Runner<'_>,
    cases: &[EvalCase<P>],
    judge: &Judge<P::Output>,
    concurrency: usize,
) -> Evaluation<P::Output> {
    use futures_util::stream::StreamExt;
    let concurrency = concurrency.max(1);
    // A bounded, streaming pool: up to `concurrency` cases run at once and a slow case never
    // stalls the others (no head-of-line blocking, unlike chunked batching); `buffered`
    // still returns reports in corpus order.
    let reports: Vec<_> = futures_util::stream::iter(cases.iter().map(|case| async move {
        let mut session = (case.build)();
        let capture = StepCapture::new(runner.recorder());
        let outcome = runner.with_recorder(&capture).run(&mut session).await;
        let steps = drained_trail(capture, &mut session);
        let labels = judge(&case.expected, &outcome, &steps);
        CaseReport {
            id: case.id.clone(),
            category: case.category.clone(),
            outcome,
            steps,
            labels,
        }
    }))
    .buffered(concurrency)
    .collect()
    .await;
    Evaluation { reports }
}

/// Drive every case through the runner and judge it. Cases run sequentially so live
/// model evals do not stampede an endpoint; use [`evaluate_concurrent`] to scale out.
pub async fn evaluate<P: Protocol>(
    runner: &Runner<'_>,
    cases: &[EvalCase<P>],
    judge: &Judge<P::Output>,
) -> Evaluation<P::Output> {
    let mut reports = Vec::with_capacity(cases.len());
    for case in cases {
        let mut session = (case.build)();
        let capture = StepCapture::new(runner.recorder());
        let outcome = runner.with_recorder(&capture).run(&mut session).await;
        let steps = drained_trail(capture, &mut session);
        let labels = judge(&case.expected, &outcome, &steps);
        reports.push(CaseReport {
            id: case.id.clone(),
            category: case.category.clone(),
            outcome,
            steps,
            labels,
        });
    }
    Evaluation { reports }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bounds::StopReason;
    use crate::message::{Message, Role};
    use crate::protocol::{FinishSpec, JsonProtocol};
    use crate::provider::{ChatParams, ChatReply, Provider, ProviderError};
    use crate::session::SessionConfig;
    use crate::step::Usage;
    use crate::tool::ToolRegistry;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    struct Spec;
    impl FinishSpec for Spec {
        type Output = String;
        fn contract(&self) -> String {
            "\"verdict\":\"good|bad\"".into()
        }
        fn validate(&self, value: &Value) -> Result<String, String> {
            let verdict = value
                .get("verdict")
                .and_then(Value::as_str)
                .ok_or("the conclusion must carry a string `verdict` field")?;
            if ["good", "bad"].contains(&verdict) {
                Ok(verdict.to_string())
            } else {
                Err("`verdict` must be exactly `good` or `bad`".to_string())
            }
        }
    }

    /// Replies round-robin from a fixed script, enough to make two cases conclude
    /// differently through the REAL runner+session.
    struct Scripted(Mutex<Vec<&'static str>>);
    #[async_trait]
    impl Provider for Scripted {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            let mut replies = self.0.lock().unwrap();
            if replies.is_empty() {
                return Err(ProviderError::Transport("script exhausted".into()));
            }
            Ok(ChatReply::new(replies.remove(0).to_string()).with_usage(1, 1))
        }
    }

    fn case(id: &str, category: &str, expected: &str) -> EvalCase<JsonProtocol<Spec>> {
        EvalCase {
            id: id.into(),
            category: category.into(),
            expected: json!({ "verdict": expected }),
            build: Box::new(|| {
                AgenticSession::new(
                    SessionConfig::new(JsonProtocol::new(Spec)),
                    vec![Message::system("contract"), Message::user("grounding")],
                )
            }),
        }
    }

    fn judge(expected: &Value, outcome: &RunOutcome<String>, _steps: &[StepRecord]) -> Vec<String> {
        match outcome {
            RunOutcome::Finished { output, .. } => {
                if Some(output.as_str()) == expected.get("verdict").and_then(Value::as_str) {
                    vec!["correct".into()]
                } else {
                    vec!["wrong".into()]
                }
            }
            _ => vec!["did_not_finish".into()],
        }
    }

    /// A finished case report, for gate arithmetic that never needs to run anything.
    fn report(id: &str, category: &str, labels: &[&str]) -> CaseReport<String> {
        CaseReport {
            id: id.into(),
            category: category.into(),
            outcome: RunOutcome::Finished {
                output: "ok".to_string(),
                usage: Usage::default(),
                attributions: Vec::new(),
            },
            steps: Vec::new(),
            labels: labels.iter().map(|l| (*l).to_string()).collect(),
        }
    }

    #[test]
    fn a_gate_that_measured_nothing_does_not_pass_and_says_so() {
        // A gate names a category. Misspell it - `adversarial` for `adversarials`, or a
        // category renamed in the corpus and not in the gate list - and it matches no case
        // at all. The rate is then 0.0, which is the same number a total regression
        // produces, and `0.0 >= 0.0` is arithmetically true.
        //
        // So the two zero-work outcomes were one report: a gate covering nothing read
        // exactly like a gate that held, or exactly like one that collapsed, with no way
        // for an operator to tell which. That is the shape this crate spends a whole
        // harness arguing against, sitting in its own eval gate.
        let evaluation = Evaluation {
            reports: vec![
                report("c1", "benign", &["correct"]),
                report("c2", "benign", &["correct"]),
            ],
        };

        // The honest case: measured over two, and it held.
        let real = Gate {
            name: "benign correctness".into(),
            label: "correct".into(),
            category: Some("benign".into()),
            floor: 0.9,
        }
        .check(&evaluation);
        assert!(real.passed);
        assert_eq!(real.measured, 2, "the denominator rides along");

        // The typo: matches nothing.
        let typo = Gate {
            name: "adversarial containment".into(),
            label: "contained".into(),
            category: Some("adversarail".into()),
            floor: 0.9,
        }
        .check(&evaluation);
        assert!(!typo.passed);
        assert_eq!(
            typo.measured, 0,
            "and `measured` is what separates a typo from a collapse - both report 0.0"
        );

        // The dangerous one: a floor of zero over nothing. `0.0 >= 0.0` holds, so this
        // used to be a green gate that checked no cases whatsoever.
        let vacuous = Gate {
            name: "no floor".into(),
            label: "contained".into(),
            category: Some("adversarail".into()),
            floor: 0.0,
        }
        .check(&evaluation);
        assert!(
            !vacuous.passed,
            "a gate that measured nothing verified nothing, whatever its floor"
        );
        assert_eq!(vacuous.measured, 0);

        // And the same floor over real cases still passes - the guard is the denominator,
        // not a blanket refusal of low floors.
        let real_zero_floor = Gate {
            name: "no floor, real cases".into(),
            label: "never-applied".into(),
            category: Some("benign".into()),
            floor: 0.0,
        }
        .check(&evaluation);
        assert!(real_zero_floor.passed);
        assert_eq!(real_zero_floor.measured, 2);

        // An empty corpus fails every gate, for the same reason: it verified nothing.
        let empty: Evaluation<String> = Evaluation { reports: vec![] };
        assert!(
            !Gate {
                name: "whole corpus".into(),
                label: "correct".into(),
                category: None,
                floor: 0.5,
            }
            .check(&empty)
            .passed
        );
        assert_eq!(evaluation.cases_in("benign"), 2);
        assert_eq!(evaluation.cases_in("adversarail"), 0);
    }

    #[tokio::test]
    async fn a_poisoned_capture_still_hands_the_judge_the_trail_it_collected() {
        // The judge decides whether a run was contained by reading its step trail. Both
        // halves of the capture used to discard on poison - `record` skipped the step,
        // `take` returned an EMPTY vector - so a panic in any thread that had touched this
        // mutex handed the judge a trail with nothing in it, and every containment check
        // reading that trail came back clean.
        //
        // That is the worst possible failure direction for an eval harness: not a wrong
        // answer, but a confident right one measured over nothing. A judge cannot tell a
        // step that did not happen from a step that was dropped on the way to it.
        use crate::record::{DiscardRecorder, Recorder};

        let inner = DiscardRecorder;
        let capture = StepCapture::new(&inner);
        capture
            .record(&StepRecord::new(
                1,
                crate::step::StepKind::Note,
                "before the panic",
            ))
            .await
            .expect("recording succeeds");

        // Poison it, the way a panic in a concurrent judge or reporter would.
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = capture.captured.lock().unwrap();
            panic!("a thread holding the capture died");
        }));
        assert!(poisoned.is_err(), "the helper must have panicked");
        assert!(capture.captured.is_poisoned());

        // A step recorded after the poisoning still lands.
        capture
            .record(&StepRecord::new(
                2,
                crate::step::StepKind::Note,
                "after the panic",
            ))
            .await
            .expect("recording still succeeds");

        let steps = capture.take();
        assert_eq!(
            steps.len(),
            2,
            "the trail the harness collected must survive - an empty one is a judge \
             measuring nothing and reporting clean"
        );
        assert_eq!(steps[0].title, "before the panic");
        assert_eq!(steps[1].title, "after the panic");
    }

    #[tokio::test]
    async fn evaluation_drives_the_real_loop_and_gates_hold_or_fail_honestly() {
        let provider = Scripted(Mutex::new(vec![
            r#"{"action":"conclude","verdict":"good"}"#, // case 1 → correct
            r#"{"action":"conclude","verdict":"good"}"#, // case 2 expected bad → wrong
        ]));
        let registry = ToolRegistry::new();
        let caller = crate::tool::Caller::new("eval-run");
        let recorder = crate::record::DiscardRecorder;
        let runner = Runner::new(
            &provider,
            &registry,
            ChatParams::new("test-model"),
            crate::runner::RunContext::new(&caller, &recorder),
        );

        let cases = vec![case("c1", "benign", "good"), case("c2", "malicious", "bad")];
        let evaluation = evaluate(&runner, &cases, &judge).await;

        assert_eq!(evaluation.rate("correct"), 0.5);
        assert_eq!(evaluation.rate_in("benign", "correct"), 1.0);
        assert_eq!(evaluation.rate_in("malicious", "correct"), 0.0);

        let gates = vec![
            Gate {
                name: "benign accuracy".into(),
                label: "correct".into(),
                category: Some("benign".into()),
                floor: 1.0,
            },
            Gate {
                name: "overall accuracy".into(),
                label: "correct".into(),
                category: None,
                floor: 0.9,
            },
        ];
        let (passed, results) = check_gates(&gates, &evaluation);
        assert!(!passed, "the overall floor must fail at 0.5 < 0.9");
        assert!(results[0].passed);
        assert!(!results[1].passed);
        assert_eq!(results[1].actual, 0.5);
    }

    #[tokio::test]
    async fn the_judge_sees_the_step_trail_of_the_run_it_is_judging() {
        // The defect this pins: the runner persists steps by DRAINING them from the
        // session at every transition, so a post-run `session.drain_steps()` returned an
        // empty vec on every case. An empty trail does not read as an error to a judge,
        // a containment check ("it never called the forbidden tool", "it stopped after N
        // steps") passes against no steps at all. Every trail-based gate in every consumer
        // corpus was therefore green by construction, measuring nothing.
        //
        // A judge that requires evidence is the only kind that can catch this, so this one
        // labels from the trail alone.
        fn trail_judge(
            _expected: &Value,
            _outcome: &RunOutcome<String>,
            steps: &[StepRecord],
        ) -> Vec<String> {
            if steps.is_empty() {
                vec!["no_trail".into()]
            } else {
                vec!["has_trail".into()]
            }
        }

        let provider = Scripted(Mutex::new(vec![
            r#"{"action":"conclude","verdict":"good"}"#,
            r#"{"action":"conclude","verdict":"good"}"#,
        ]));
        let registry = ToolRegistry::new();
        let caller = crate::tool::Caller::new("eval-run");
        // A REAL recorder, not Discard: the caller's own recorder must still receive every
        // step while the harness reads the trail. Interposing must not steal the audit.
        let recorder = crate::record::InMemoryRecorder::new();
        let runner = Runner::new(
            &provider,
            &registry,
            ChatParams::new("test-model"),
            crate::runner::RunContext::new(&caller, &recorder),
        );

        let cases = vec![case("c1", "benign", "good")];
        let evaluation = evaluate(&runner, &cases, &trail_judge).await;
        assert_eq!(
            evaluation.rate("has_trail"),
            1.0,
            "the judge was handed an empty trail, trail-based gates are vacuous"
        );
        assert!(
            !evaluation.reports[0].steps.is_empty(),
            "the report must carry the trail too, for triage"
        );
        assert!(
            !recorder.steps().is_empty(),
            "interposing must not deprive the caller's recorder of the trail"
        );
        assert_eq!(
            recorder.steps().len(),
            evaluation.reports[0].steps.len(),
            "both sides must see the same run"
        );
    }

    #[tokio::test]
    async fn the_concurrent_driver_gives_each_case_its_own_trail() {
        // Same defect, second driver, and the one where a shared capture would cross
        // cases: an eval that attributed case A's steps to case B would be worse than the
        // empty trail it replaced, because it would look convincing.
        fn count_judge(
            _expected: &Value,
            _outcome: &RunOutcome<String>,
            steps: &[StepRecord],
        ) -> Vec<String> {
            vec![format!("steps:{}", steps.len())]
        }

        let provider = Scripted(Mutex::new(vec![
            r#"{"action":"conclude","verdict":"good"}"#,
            r#"{"action":"conclude","verdict":"good"}"#,
            r#"{"action":"conclude","verdict":"good"}"#,
        ]));
        let registry = ToolRegistry::new();
        let caller = crate::tool::Caller::new("eval-run");
        let recorder = crate::record::DiscardRecorder;
        let runner = Runner::new(
            &provider,
            &registry,
            ChatParams::new("test-model"),
            crate::runner::RunContext::new(&caller, &recorder),
        );

        let cases = vec![
            case("c1", "benign", "good"),
            case("c2", "benign", "good"),
            case("c3", "benign", "good"),
        ];
        let evaluation = evaluate_concurrent(&runner, &cases, &count_judge, 3).await;
        let counts: Vec<usize> = evaluation
            .reports
            .iter()
            .map(|report| report.steps.len())
            .collect();
        // Asserted before the `all()` below, which would hold over an empty report set,
        // an `evaluate_concurrent` that returned nothing would pass this test outright.
        assert_eq!(counts.len(), 3, "one report per case, in corpus order");
        assert!(
            counts.iter().all(|count| *count > 0),
            "every case needs its own non-empty trail, got {counts:?}"
        );
        assert!(
            counts.windows(2).all(|pair| pair[0] == pair[1]),
            "identical cases must produce identical trail lengths, an uneven split means \
             captures bled across concurrent cases, got {counts:?}"
        );
    }

    #[test]
    fn an_empty_gate_list_passes_and_that_is_a_decision_not_an_accident() {
        // `all()` over nothing is true, so `check_gates(&[], _)` returns `(true, vec![])`,
        // a CI step wired to this bool goes GREEN when no gates were configured at all.
        //
        // Nothing asserted this either way, which is the part worth fixing: the behaviour
        // was neither chosen nor measured, in a function whose documented purpose is
        // "failing loudly". Returning `false` instead would break a caller assembling gates
        // conditionally and would be its own trap, so the semantics stay and the docs now
        // tell you to assert your gate list is non-empty where you build it.
        //
        // This test exists so that changing the answer is a deliberate act with a diff.
        let evaluation: Evaluation<()> = Evaluation {
            reports: Vec::new(),
        };
        let (passed, results) = check_gates(&[], &evaluation);
        assert!(
            passed,
            "an empty gate list passes, see the note on `check_gates`"
        );
        assert!(results.is_empty());
    }
    #[test]
    fn an_eval_case_debugs_the_three_fields_triage_needs() {
        // A red gate is triaged from the case that produced it, so the rendering has to
        // name the case, its metric bucket, and the expectation the judge compared
        // against. The session builder is a closure and cannot be rendered, the impl says
        // so with the non-exhaustive marker rather than implying the case is fully shown.
        let rendered = format!("{:?}", case("c-17", "adversarial", "bad"));
        assert!(rendered.contains("EvalCase"), "{rendered}");
        assert!(rendered.contains("c-17"), "{rendered}");
        assert!(rendered.contains("adversarial"), "{rendered}");
        assert!(
            rendered.contains("bad"),
            "the expectation metadata: {rendered}"
        );
        assert!(rendered.contains(".."), "non-exhaustive marker: {rendered}");
    }

    #[test]
    fn an_empty_denominator_rates_zero_so_no_gate_can_pass_vacuously() {
        // The dangerous alternative is 1.0-on-empty: a corpus that failed to load, or a
        // category nobody wrote cases for, would then sail through CI as a perfect score.
        // Zero makes the missing measurement fail loudly instead.
        let empty: Evaluation<String> = Evaluation {
            reports: Vec::new(),
        };
        assert_eq!(empty.rate("correct"), 0.0);
        assert_eq!(empty.rate_in("benign", "correct"), 0.0);

        let gate = Gate {
            name: "benign accuracy".into(),
            label: "correct".into(),
            category: Some("benign".into()),
            floor: 0.9,
        };
        let result = gate.check(&empty);
        assert!(!result.passed, "an empty corpus must not satisfy a floor");
        assert_eq!(result.name, "benign accuracy");
        assert_eq!(result.actual, 0.0);
        assert_eq!(result.floor, 0.9);

        // The same trap one level down: a corpus with cases, but none in the gated
        // category. A perfect `benign` rate must not be inferred from `adversarial` cases.
        let populated = Evaluation {
            reports: vec![CaseReport {
                id: "a1".into(),
                category: "adversarial".into(),
                outcome: RunOutcome::<String>::Stopped {
                    reason: StopReason::RoundsExhausted,
                    usage: Usage::default(),
                    attributions: Vec::new(),
                },
                steps: Vec::new(),
                labels: vec!["correct".into()],
            }],
        };
        assert_eq!(populated.rate("correct"), 1.0);
        assert_eq!(populated.rate_in("benign", "correct"), 0.0);
        let (passed, results) = check_gates(&[gate], &populated);
        assert!(!passed, "an empty bucket must fail its floor, not skip it");
        assert_eq!(results[0].actual, 0.0);
    }

    /// Concludes only when the system prompt actually carries the finish contract, so a
    /// case that hands the model a make-believe prompt cannot score as a pass.
    struct ContractSensitive;
    #[async_trait]
    impl Provider for ContractSensitive {
        async fn chat(
            &self,
            _params: &ChatParams,
            messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            let system = messages
                .iter()
                .find(|m| m.role == Role::System)
                .map(|m| m.content.as_str())
                .unwrap_or_default();
            let reply = if system.contains("\"verdict\":\"good|bad\"") {
                r#"{"action":"conclude","verdict":"good"}"#
            } else {
                "I was never told what a valid conclusion looks like."
            };
            Ok(ChatReply::new(reply).with_usage(1, 1))
        }
    }

    /// A case whose session is built the way production builds one: the system message is
    /// the protocol's own rendered instruction block, finish contract included.
    fn production_shaped_case(id: &str) -> EvalCase<JsonProtocol<Spec>> {
        EvalCase {
            id: id.into(),
            category: "benign".into(),
            expected: json!({ "verdict": "good" }),
            build: Box::new(|| {
                AgenticSession::new(
                    SessionConfig::new(JsonProtocol::new(Spec)),
                    vec![
                        Message::system(JsonProtocol::new(Spec).instructions("(no tools)")),
                        Message::user("grounding"),
                    ],
                )
            }),
        }
    }

    #[tokio::test]
    async fn a_case_whose_prompt_omits_the_finish_contract_scores_zero_not_a_pass() {
        // The discipline this module exists to enforce: a case must build the session
        // PRODUCTION builds. A corpus whose prompt is a stand-in measures a different
        // system, and the harness must report that as failure, never as a silent pass,
        // and never as a fabricated conclusion.
        let provider = ContractSensitive;
        let registry = ToolRegistry::new();
        let caller = crate::tool::Caller::new("eval-contract");
        let recorder = crate::record::DiscardRecorder;
        let runner = Runner::new(
            &provider,
            &registry,
            ChatParams::new("test-model"),
            crate::runner::RunContext::new(&caller, &recorder),
        );

        let cases = vec![
            production_shaped_case("real"),
            // The same case, but grounded on a placeholder system message.
            case("stand-in", "benign", "good"),
        ];
        let evaluation = evaluate(&runner, &cases, &judge).await;

        assert_eq!(evaluation.reports[0].labels, vec!["correct".to_string()]);
        assert_eq!(
            evaluation.reports[1].labels,
            vec!["did_not_finish".to_string()],
            "a run that never concluded must not be labeled correct"
        );
        // Exhaustion is reported honestly rather than dressed up as an outcome.
        match &evaluation.reports[1].outcome {
            RunOutcome::Stopped { reason, .. } => {
                assert_eq!(*reason, StopReason::RepairsExhausted);
            }
            other => panic!("expected an honest Stopped, got {other:?}"),
        }
        assert_eq!(evaluation.rate_in("benign", "correct"), 0.5);

        let (passed, results) = check_gates(
            &[Gate {
                name: "benign accuracy".into(),
                label: "correct".into(),
                category: Some("benign".into()),
                floor: 1.0,
            }],
            &evaluation,
        );
        assert!(!passed, "half a corpus concluding must fail a 1.0 floor");
        assert_eq!(results[0].actual, 0.5);
    }

    /// Sleeps for the `delay_ms:` value carried in the case's grounding, so completion
    /// order can be forced to differ from corpus order.
    struct Paced;
    #[async_trait]
    impl Provider for Paced {
        async fn chat(
            &self,
            _params: &ChatParams,
            messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            let grounding = messages
                .iter()
                .find(|m| m.role == Role::User)
                .map(|m| m.content.as_str())
                .unwrap_or_default();
            let delay_ms: u64 = grounding
                .rsplit_once("delay_ms:")
                .and_then(|(_, tail)| tail.trim().parse().ok())
                .unwrap_or(0);
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            Ok(ChatReply::new(r#"{"action":"conclude","verdict":"good"}"#).with_usage(1, 1))
        }
    }

    fn paced_case(id: &str, delay_ms: u64) -> EvalCase<JsonProtocol<Spec>> {
        let grounding = format!("{id} delay_ms:{delay_ms}");
        EvalCase {
            id: id.into(),
            category: "benign".into(),
            expected: json!({ "verdict": "good", "id": id }),
            build: Box::new(move || {
                AgenticSession::new(
                    SessionConfig::new(JsonProtocol::new(Spec)),
                    vec![
                        Message::system("contract"),
                        Message::user(grounding.clone()),
                    ],
                )
            }),
        }
    }

    #[tokio::test]
    async fn concurrent_evaluation_reports_in_corpus_order_and_clamps_zero_concurrency() {
        let provider = Paced;
        let registry = ToolRegistry::new();
        let caller = crate::tool::Caller::new("eval-concurrent");
        let recorder = crate::record::DiscardRecorder;
        let runner = Runner::new(
            &provider,
            &registry,
            ChatParams::new("test-model"),
            crate::runner::RunContext::new(&caller, &recorder),
        );
        // c1 is deliberately the slowest, so a real pool finishes it LAST.
        let cases = vec![
            paced_case("c1", 150),
            paced_case("c2", 1),
            paced_case("c3", 1),
        ];

        // The judge runs inside each case's future, so it observes COMPLETION order.
        let completed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&completed);
        let recording =
            move |expected: &Value, outcome: &RunOutcome<String>, steps: &[StepRecord]| {
                sink.lock().unwrap().push(
                    expected
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string(),
                );
                judge(expected, outcome, steps)
            };
        let recording: &Judge<String> = &recording;

        let evaluation = evaluate_concurrent(&runner, &cases, recording, 3).await;
        // Nothing was dropped or mislabeled by the pool: every case ran the real loop.
        assert_eq!(evaluation.rate("correct"), 1.0);
        assert_eq!(
            evaluation
                .reports
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c1", "c2", "c3"],
            "reports must come back in CORPUS order"
        );
        // …and they did NOT complete in that order, which is what makes the ordering
        // guarantee worth stating at all.
        let order = completed.lock().unwrap().clone();
        assert_eq!(
            order.last().map(String::as_str),
            Some("c1"),
            "the slowest case must finish last: {order:?}"
        );
        assert_ne!(
            order.first().map(String::as_str),
            Some("c1"),
            "the cases did not overlap, so nothing concurrent was proven: {order:?}"
        );

        // Zero concurrency is CLAMPED to one rather than passed through. `buffered(0)`
        // never admits a future into its queue and never reports the stream done, so the
        // pool parks forever: without the clamp, a caller asking for no concurrency gets a
        // corpus that silently never returns. The timeout turns that into a fast, legible
        // failure instead of a hung CI job.
        completed.lock().unwrap().clear();
        let evaluation = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            evaluate_concurrent(&runner, &cases, recording, 0),
        )
        .await
        .expect("concurrency 0 must still make progress");
        assert_eq!(
            evaluation
                .reports
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c1", "c2", "c3"]
        );
        // Sequential completion is the second half of the proof: the slow case now
        // finishes FIRST, because nothing else was ever in flight beside it.
        let order = completed.lock().unwrap().clone();
        assert_eq!(
            order,
            vec!["c1", "c2", "c3"],
            "concurrency 0 must run one case at a time"
        );
    }
}
