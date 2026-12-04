//! Contention tests for the shared-state types the crate declares `Send + Sync`.
//!
//! `tests/api_conformance.rs` proves these types may cross a task boundary; nothing there
//! proves they behave once tasks actually collide on their mutable state, the only
//! multi-thread tests in the tree poison a mutex on purpose, and the one test that shares
//! a registry across provably-overlapping futures shares an *empty* one. Every test here
//! shares one instance across many tasks on a multi-threaded runtime and asserts the
//! invariant that matters under interleaving: at-most-once execution for
//! [`Idempotency::Once`], no lost writes in the stores and recorders, spacing that still
//! holds when callers arrive together, and a fallback chain whose health map stays
//! consistent while many calls fail over at once.
//!
//! The stubs deliberately yield or gather inside the contended section: with no await
//! point in the shared path, "concurrent" futures can run back to back and a broken
//! check-then-act implementation still passes, the green-but-empty failure mode this
//! crate's own security suite warns about.

#![cfg(feature = "client")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use polarstrike_agentic::tool::{ToolDenial, tool_async_trait};
use serde_json::{Value, json};

/// An effectful tool (so [`Idempotency::Once`] applies by default) that counts real
/// executions. It yields several times before the effect lands, widening the window
/// between the registry's reservation and the observable side effect: an implementation
/// refactored to reserve *after* executing would overlap with its peers here and
/// double-fire visibly, instead of passing on scheduling luck.
struct OnceWrite(Arc<AtomicUsize>);

#[tool_async_trait]
impl Tool for OnceWrite {
    fn name(&self) -> &str {
        "provision_host"
    }
    fn catalog_line(&self) -> String {
        "provision_host {\"host\":\"<id>\"} → provisions the host exactly once".into()
    }
    fn safety(&self) -> Safety {
        Safety::Effectful
    }
    async fn invoke(&self, _input: &Value, _context: &ToolContext<'_>) -> Result<Value, ToolError> {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        let executions = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(json!({ "executions": executions }))
    }
}

/// Guards the vulnerability class SECURITY.md declares outright: an `Idempotency::Once`
/// tool executing the same `(run, tool, input)` twice. The sequential repeat tests prove
/// the ledger *remembers*; only a concurrent hammer proves the slot is reserved BEFORE
/// execution, the property that stops a parallel batch or two racing drivers from
/// double-firing an irreversible action.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exactly_one_of_many_concurrent_identical_dispatches_executes_a_once_tool() {
    let executions = Arc::new(AtomicUsize::new(0));
    let registry = Arc::new(
        ToolRegistry::new()
            .allow_effectful()
            .register(OnceWrite(Arc::clone(&executions))),
    );
    let caller = Caller::new("run-contended");

    let handles: Vec<_> = (0..32)
        .map(|_| {
            let registry = Arc::clone(&registry);
            let caller = caller.clone();
            tokio::spawn(async move {
                registry
                    .dispatch("provision_host", &json!({ "host": "h-1" }), &caller)
                    .await
            })
        })
        .collect();

    let mut succeeded = 0usize;
    let mut refused = 0usize;
    for handle in handles {
        match handle.await.expect("no dispatch task may panic") {
            Ok(out) => {
                // The winner is the ONLY execution, so its counter reads 1 regardless of
                // which task won the race.
                assert_eq!(out["executions"], json!(1), "{out}");
                succeeded += 1;
            }
            Err(error) => {
                assert_eq!(error.kind(), &ToolDenial::NotRepeatable, "{error}");
                assert!(!error.is_retryable(), "a refused repeat must be closed");
                refused += 1;
            }
        }
    }
    assert_eq!((succeeded, refused), (1, 31));
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "a concurrent duplicate reached execution"
    );

    // One burned fingerprint, not a burned registry: a different input, a different run,
    // and a retired run all still execute.
    registry
        .dispatch("provision_host", &json!({ "host": "h-2" }), &caller)
        .await
        .expect("a distinct input is a distinct invocation");
    registry
        .dispatch(
            "provision_host",
            &json!({ "host": "h-1" }),
            &Caller::new("run-other"),
        )
        .await
        .expect("idempotency is run-scoped, not global");
    registry.forget_run("run-contended");
    registry
        .dispatch("provision_host", &json!({ "host": "h-1" }), &caller)
        .await
        .expect("a retired run's slots are reclaimed");
    assert_eq!(executions.load(Ordering::SeqCst), 4);
}

/// A provider that gathers every expected concurrent call on a spin-yield barrier before
/// serving any of them. The barrier is the proof: it can only release if all `expected`
/// calls actually reached the endpoint, which can only happen if every one of them missed
/// the cache first.
struct Gathering {
    arrived: Arc<AtomicUsize>,
    served: Arc<AtomicUsize>,
    expected: usize,
}

#[provider_async_trait]
impl Provider for Gathering {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        self.arrived.fetch_add(1, Ordering::SeqCst);
        while self.arrived.load(Ordering::SeqCst) < self.expected {
            tokio::task::yield_now().await;
        }
        let n = self.served.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(ChatReply::new(format!("endpoint call {n}")).with_usage(1, 1))
    }
}

/// DOCUMENTS CURRENT BEHAVIOUR, deliberately: `CachedProvider::chat` is get → miss →
/// call → put with no in-flight coalescing, so K concurrent identical requests all reach
/// the endpoint and race their puts onto one key. That trade-off was implicit and
/// untested; this test makes it a visible contract. If request coalescing is ever added,
/// the gather below deadlocks into the timeout, rewrite this test then, deliberately,
/// to assert the new contract.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_identical_requests_all_race_to_the_endpoint_and_the_cache_still_settles() {
    const CALLERS: usize = 8;
    let arrived = Arc::new(AtomicUsize::new(0));
    let served = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(CachedProvider::new(
        Gathering {
            arrived: Arc::clone(&arrived),
            served: Arc::clone(&served),
            expected: CALLERS,
        },
        Arc::new(InMemoryCache::new(8)),
    ));
    let params = ChatParams::new("m");
    let messages = [Message::user("the same question")];

    let handles: Vec<_> = (0..CALLERS)
        .map(|_| {
            let provider = Arc::clone(&provider);
            let params = params.clone();
            let messages = messages.to_vec();
            tokio::spawn(async move { provider.chat(&params, &messages).await })
        })
        .collect();
    let replies = tokio::time::timeout(Duration::from_secs(10), async {
        let mut replies = Vec::new();
        for handle in handles {
            replies.push(
                handle
                    .await
                    .expect("no task may panic")
                    .expect("every concurrent call succeeds"),
            );
        }
        replies
    })
    .await
    .expect(
        "fewer identical requests reached the endpoint than were made, in-flight \
         coalescing has appeared; if that change is deliberate, rewrite this test to \
         assert the new contract",
    );

    for reply in &replies {
        assert!(
            !reply.served_from_cache,
            "a call that raced to the endpoint must not claim a cache hit"
        );
    }
    assert_eq!(
        served.load(Ordering::SeqCst),
        CALLERS,
        "every concurrent identical request reached the endpoint"
    );

    // The K racing puts landed on one key without corrupting the map: the entry survives
    // and serves the next identical request without touching the endpoint again.
    let hit = provider.chat(&params, &messages).await.expect("cache hit");
    assert!(hit.served_from_cache, "the settled entry must serve");
    assert!(
        hit.content.starts_with("endpoint call"),
        "the cached reply is one of the raced calls: {}",
        hit.content
    );
    assert_eq!(
        served.load(Ordering::SeqCst),
        CALLERS,
        "a cache hit must not reach the endpoint"
    );
}

/// A provider that answers instantly and counts calls, the spacing observed around it is
/// therefore entirely the rate limiter's doing.
struct Immediate(AtomicUsize);

#[provider_async_trait]
impl Provider for Immediate {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ChatReply::new("ok").with_usage(0, 0))
    }
}

/// rate_limit.rs documents a concurrency contract in prose, "concurrent callers queue in
/// arrival order behind the async mutex", while its own spacing test issues three
/// sequential awaits that never contend on the gate. This is the missing concurrent half:
/// N callers arriving together still start at least `min_interval` apart (so total elapsed
/// is at least (N-1) intervals), none deadlocks, and none is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn callers_arriving_together_are_still_spaced_and_none_is_lost() {
    const CALLERS: usize = 4;
    let interval = Duration::from_millis(40);
    let provider = Arc::new(RateLimitedProvider::new(
        Immediate(AtomicUsize::new(0)),
        interval,
    ));

    let started = std::time::Instant::now();
    let handles: Vec<_> = (0..CALLERS)
        .map(|_| {
            let provider = Arc::clone(&provider);
            tokio::spawn(async move {
                provider
                    .chat(&ChatParams::new("m"), &[Message::user("hi")])
                    .await
            })
        })
        .collect();
    for handle in handles {
        handle
            .await
            .expect("no task may panic")
            .expect("every spaced call succeeds");
    }
    // Call STARTS are spaced, so the last of N concurrent calls cannot start before
    // (N-1) full intervals have passed, measured at the same code points, so scheduler
    // jitter can only widen the observed gap, never shrink it.
    assert!(
        started.elapsed() >= interval * (CALLERS as u32 - 1),
        "concurrent callers were not spaced: {:?}",
        started.elapsed()
    );
}

/// A primary that holds every call briefly before failing, so many callers are inside the
/// chain, mutating the shared cooldown state, at the same time.
struct SlowFail;

#[provider_async_trait]
impl Provider for SlowFail {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        tokio::time::sleep(Duration::from_millis(20)).await;
        Err(ProviderError::Status {
            status: 503,
            body: "down".into(),
        })
    }
}

struct Healthy;

#[provider_async_trait]
impl Provider for Healthy {
    fn id(&self) -> &str {
        "secondary"
    }
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        Ok(ChatReply::new("served-by-secondary").with_usage(1, 1))
    }
}

/// Guards the fallback chain's shared health map under fan-in: 16 callers hitting a downed
/// primary at once must every one of them reach the healthy member, no call may be lost
/// to a torn cooldown update, and the map must be left consistent enough that the next
/// call still routes correctly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_calls_against_a_downed_primary_all_reach_a_healthy_member() {
    let provider = Arc::new(FallbackProvider::new(vec![
        Arc::new(SlowFail),
        Arc::new(Healthy),
    ]));

    let handles: Vec<_> = (0..16)
        .map(|_| {
            let provider = Arc::clone(&provider);
            tokio::spawn(async move {
                provider
                    .chat(&ChatParams::new("m"), &[Message::user("hi")])
                    .await
            })
        })
        .collect();
    for handle in handles {
        let reply = handle
            .await
            .expect("no task may panic")
            .expect("every call must fail over to the healthy member");
        assert_eq!(reply.content, "served-by-secondary");
    }
    assert_eq!(
        provider.last_served(),
        1,
        "the healthy member served the calls"
    );

    // The cooldown map survived the contention: a fresh call still routes and succeeds
    // (the cooled primary is deprioritized, and the chain still answers).
    let after = provider
        .chat(&ChatParams::new("m"), &[Message::user("hi")])
        .await
        .expect("the chain stays serviceable after concurrent failover");
    assert_eq!(after.content, "served-by-secondary");
}

/// The cross-thread companion to the in-crate poison tests for `InMemoryMemory`: from
/// outside the crate the mutex cannot be poisoned at all (the guards are taken only
/// inside `remember`/`recall` and nothing under them can panic), so the outside-crate
/// exercise is contention, many writers and readers colliding on one store. The defect
/// this guards is a lost write: a store that drops a record under contention reads to the
/// model as "the organisation knows nothing about this", the worst degradation the
/// memory doctrine names.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_memory_store_hammered_from_many_tasks_loses_no_writes_and_recall_stays_coherent() {
    const WRITERS: u32 = 8;
    const RECORDS_EACH: u32 = 50;
    let memory = Arc::new(InMemoryMemory::new());

    let handles: Vec<_> = (0..WRITERS)
        .map(|writer| {
            let memory = Arc::clone(&memory);
            tokio::spawn(async move {
                for item in 0..RECORDS_EACH {
                    memory
                        .remember(MemoryRecord::new(format!(
                            "beacon observation writer-{writer} item-{item}"
                        )))
                        .await
                        .expect("an in-memory write cannot fail");
                    if item % 10 == 0 {
                        // Reads interleave with the writes; they must never error and
                        // never observe a torn store.
                        memory
                            .recall("beacon", 500)
                            .await
                            .expect("recall during writes stays serviceable");
                    }
                }
            })
        })
        .collect();
    for handle in handles {
        handle.await.expect("no writer task may panic");
    }

    let all = memory
        .recall("beacon observation", 1_000)
        .await
        .expect("final recall");
    assert_eq!(
        all.len(),
        (WRITERS * RECORDS_EACH) as usize,
        "writes were lost under contention"
    );
}

/// Guards both reference audit sinks against lost records under parallel writers. The
/// audit posture is audit-first, a run that cannot write its trail does not continue,
/// so a recorder that silently drops a record under contention corrupts the one artifact
/// that makes an autonomous run reviewable.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recorders_written_from_parallel_tasks_keep_every_record() {
    const WRITERS: u32 = 8;
    const RECORDS_EACH: u32 = 25;
    let steps = Arc::new(InMemoryRecorder::new());
    let nodes = Arc::new(InMemoryGraphRecorder::new());

    let handles: Vec<_> = (0..WRITERS)
        .map(|writer| {
            let steps = Arc::clone(&steps);
            let nodes = Arc::clone(&nodes);
            tokio::spawn(async move {
                for item in 0..RECORDS_EACH {
                    steps
                        .record(&StepRecord::new(
                            writer * RECORDS_EACH + item,
                            StepKind::Note,
                            format!("audit from writer-{writer}"),
                        ))
                        .await
                        .expect("step record");
                    nodes
                        .record(&NodeRecord::new(
                            writer * RECORDS_EACH + item,
                            writer,
                            format!("writer-{writer}"),
                            NodeRecordKind::Ran,
                        ))
                        .await
                        .expect("node record");
                }
            })
        })
        .collect();
    for handle in handles {
        handle.await.expect("no writer task may panic");
    }

    let total = (WRITERS * RECORDS_EACH) as usize;
    assert_eq!(steps.steps().len(), total, "step records were lost");
    assert_eq!(nodes.records().len(), total, "node records were lost");
    // Not merely the right count: each writer's own records all survived, so no writer's
    // batch was swallowed whole while another double-counted.
    for writer in 0..WRITERS {
        let name = format!("writer-{writer}");
        assert_eq!(
            nodes.records().iter().filter(|r| r.node == name).count(),
            RECORDS_EACH as usize,
            "{name} lost node records"
        );
        let title = format!("audit from writer-{writer}");
        assert_eq!(
            steps.steps().iter().filter(|s| s.title == title).count(),
            RECORDS_EACH as usize,
            "{name} lost step records"
        );
    }
}

/// Concludes immediately, after yielding so concurrent runs genuinely interleave.
struct Concluding;

#[provider_async_trait]
impl Provider for Concluding {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        tokio::task::yield_now().await;
        Ok(ChatReply::new(r#"{"action":"conclude","answer":"done"}"#).with_usage(1, 1))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_runs_sharing_one_recorder_stay_separable() {
    // `seq` is monotonic WITHIN a session and restarts at 1, so two runs writing to one
    // recorder interleave records carrying identical numbers. Until every record carried
    // its run's identity, the merged trail could not be split back into the runs that
    // produced it, which is the difference between an audit trail and a pile of lines,
    // for a crate whose runner docs say a system that cannot write down what it did has no
    // business acting.
    let recorder = Arc::new(InMemoryRecorder::new());
    let registry = Arc::new(ToolRegistry::new());
    let provider = Arc::new(Concluding);

    let mut tasks = Vec::new();
    for n in 0..6 {
        let (recorder, registry, provider) = (recorder.clone(), registry.clone(), provider.clone());
        tasks.push(tokio::spawn(async move {
            let caller = Caller::new(format!("run-{n}"))
                .with_realm(format!("realm-{}", n % 2))
                .with_principal(format!("user-{n}"));
            let runner = Runner::new(
                provider.as_ref(),
                registry.as_ref(),
                ChatParams::new("m"),
                RunContext::new(&caller, recorder.as_ref()),
            );
            let mut session = AgenticSession::new(
                SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
                vec![Message::system("contract"), Message::user("go")],
            );
            let outcome = runner.run(&mut session).await;
            assert!(outcome.output().is_some(), "run-{n} must finish");
        }));
    }
    for task in tasks {
        task.await.expect("no run panics");
    }

    let steps = recorder.steps();
    assert!(!steps.is_empty(), "the shared recorder must hold the trail");
    assert!(
        steps.iter().all(|s| s.run_id.is_some()),
        "every record must name its run"
    );

    // The trail splits cleanly back into six runs, and each run's own sequence is intact.
    for n in 0..6 {
        let id = format!("run-{n}");
        let mine: Vec<_> = steps
            .iter()
            .filter(|s| s.run_id.as_deref() == Some(&id))
            .collect();
        assert!(!mine.is_empty(), "{id} left no records");
        assert!(
            mine.iter()
                .all(|s| s.realm.as_deref() == Some(&format!("realm-{}", n % 2))
                    && s.principal.as_deref() == Some(&format!("user-{n}"))),
            "{id}: identity must match the caller that ran it"
        );
        let seqs: Vec<u32> = mine.iter().map(|s| s.seq).collect();
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            seqs.len(),
            "{id}: its own sequence numbers must not repeat, got {seqs:?}"
        );
    }

    // And the identity is what makes them separable: without it these would be one
    // undifferentiated pile in which seq 1 appears six times.
    let ones = steps.iter().filter(|s| s.seq == 1).count();
    assert_eq!(
        ones, 6,
        "each run contributes its own seq 1. That is the ambiguity"
    );
    assert!(
        steps.iter().all(|s| s.recorded_at_ms.is_some()),
        "every record must carry when it was written"
    );
}

/// Concludes only after it has seen the refund tool's result; asks for it first.
struct RefundThenConclude;

#[provider_async_trait]
impl Provider for RefundThenConclude {
    async fn chat(
        &self,
        _params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let seen = messages.iter().any(|m| m.content.contains("issued"));
        let reply = if seen {
            r#"{"action":"conclude","answer":"refunded"}"#.to_string()
        } else {
            r#"{"action":"tool","tool":"issue_refund","input":{"amount":500}}"#.to_string()
        };
        Ok(ChatReply::new(reply).with_usage(1, 1))
    }
}

/// A real side effect, so "was it gated?" is answered by whether money moved.
struct IssueRefund(Arc<AtomicUsize>);

#[tool_async_trait]
impl Tool for IssueRefund {
    fn name(&self) -> &str {
        "issue_refund"
    }
    fn catalog_line(&self) -> String {
        "issue_refund {\"amount\": <int>} → issues a refund".to_string()
    }
    fn safety(&self) -> Safety {
        Safety::Effectful
    }
    async fn invoke(&self, _input: &Value, _cx: &ToolContext<'_>) -> Result<Value, ToolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "status": "issued" }))
    }
}

/// A batch of three, so "was the batch gated?" is answered per call.
struct CountingTool(&'static str, Arc<AtomicUsize>);

#[tool_async_trait]
impl Tool for CountingTool {
    fn name(&self) -> &str {
        self.0
    }
    fn catalog_line(&self) -> String {
        format!("{} {{}} \u{2192} does a thing", self.0)
    }
    fn safety(&self) -> Safety {
        Safety::Effectful
    }
    async fn invoke(&self, _input: &Value, _cx: &ToolContext<'_>) -> Result<Value, ToolError> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "ok": true }))
    }
}

/// One batch of three calls, then a conclusion.
struct BatchThenConclude;

#[provider_async_trait]
impl Provider for BatchThenConclude {
    async fn chat(
        &self,
        _params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let seen = messages.iter().any(|m| m.content.contains("\"ok\""));
        let reply = if seen {
            r#"{"action":"conclude","answer":"done"}"#.to_string()
        } else {
            r#"{"action":"tools","calls":[
                 {"tool":"read_ticket","input":{}},
                 {"tool":"issue_refund","input":{"amount":500}},
                 {"tool":"close_ticket","input":{}}]}"#
                .to_string()
        };
        Ok(ChatReply::new(reply).with_usage(1, 1))
    }
}

/// Approving one call of a batch is not approving the others, so none of them run.
///
/// The single-call test above proves a gated tool does not execute. It cannot prove this:
/// with one call in flight, "the suspended call did not run" and "no call ran" are the same
/// sentence, and a gate consulted only about the FIRST call passes it unchanged. The rule
/// needs a batch whose gated call is not the first one.
///
/// What makes it load-bearing is the call the gate APPROVED. `read_ticket` was cleared to
/// run and still must not run, because the reviewer has not answered the refund yet and the
/// batch is one decision. A gate that dispatched the approved calls first would look correct
/// from the model's side -- it gets a suspension, nothing it asked for is finished -- while
/// having already spent the effects that the pending decision was supposed to gate.
#[tokio::test]
async fn one_gated_call_suspends_the_whole_batch_including_the_calls_it_approved() {
    use polarstrike_agentic::runner::{GatedRun, ToolGate};

    let read = Arc::new(AtomicUsize::new(0));
    let refund = Arc::new(AtomicUsize::new(0));
    let close = Arc::new(AtomicUsize::new(0));
    let provider = BatchThenConclude;
    let registry = ToolRegistry::new()
        .allow_effectful()
        .register(CountingTool("read_ticket", read.clone()))
        .register(CountingTool("issue_refund", refund.clone()))
        .register(CountingTool("close_ticket", close.clone()));
    let caller = Caller::new("support-99").with_permissions(["refunds:issue"]);
    let recorder = InMemoryRecorder::new();
    let runner = Runner::new(
        &provider,
        &registry,
        ChatParams::new("m"),
        RunContext::new(&caller, &recorder),
    );
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        vec![
            Message::system("contract"),
            Message::user("refund my order and close it"),
        ],
    );

    let outcome = runner
        .run_gated(&mut session, &mut |tool, _input| match tool {
            // Only the middle call is held. The other two are explicitly approved.
            "issue_refund" => ToolGate::Suspend,
            _ => ToolGate::Execute,
        })
        .await;

    let GatedRun::Suspended { tool, .. } = outcome else {
        panic!("a gate on the second call must still suspend the run, got {outcome:?}");
    };
    assert_eq!(
        tool, "issue_refund",
        "the suspension names the call the gate actually held, not the first in the batch"
    );
    assert_eq!(
        (
            read.load(Ordering::SeqCst),
            refund.load(Ordering::SeqCst),
            close.load(Ordering::SeqCst),
        ),
        (0, 0, 0),
        "read_ticket was APPROVED and must still not have run: approving one call of three \
         is not approving the batch, and a decision is pending on the other two"
    );

    // The trail has to say the same thing, in the words a reviewer will read.
    let note = recorder
        .steps()
        .into_iter()
        .find(|s| s.title == "Suspended for a decision")
        .expect("the trail must name the pause");
    let body = note.note.unwrap_or_default();
    assert!(
        body.contains("issue_refund") && body.contains("3 call(s)"),
        "the record must name what it paused on and how much did not run: {body}"
    );

    // Parked on the WHOLE batch: the session still expects three results, not one.
    let turn = session
        .feed_tool_results(vec![
            ToolOutcome::new(json!({"ok": true})),
            ToolOutcome::new(json!({"ok": true})),
            ToolOutcome::new(json!({"ok": true})),
        ])
        .expect("the session is parked on the batch it was suspended in");
    assert!(
        matches!(turn, Turn::CallModel),
        "feeding the whole approved batch resumes the loop: {turn:?}"
    );
}

#[tokio::test]
async fn a_gated_tool_suspends_the_run_without_executing_and_resumes_where_it_paused() {
    use polarstrike_agentic::runner::{GatedRun, ToolGate};

    let issued = Arc::new(AtomicUsize::new(0));
    let provider = RefundThenConclude;
    // `allow_effectful` is required because the registry default-denies effects, gate 2.
    // Without it the dispatch is refused and the refusal comes back as evidence, which is
    // how the first draft of this test looped instead of finishing.
    let registry = ToolRegistry::new()
        .allow_effectful()
        .register(IssueRefund(issued.clone()));
    let caller = Caller::new("support-42").with_permissions(["refunds:issue"]);
    let recorder = InMemoryRecorder::new();
    let runner = Runner::new(
        &provider,
        &registry,
        ChatParams::new("m"),
        RunContext::new(&caller, &recorder),
    );
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        vec![
            Message::system("contract"),
            Message::user("refund my order"),
        ],
    );

    let outcome = runner
        .run_gated(&mut session, &mut |tool, _input| match tool {
            "issue_refund" => ToolGate::Suspend,
            _ => ToolGate::Execute,
        })
        .await;

    let GatedRun::Suspended { tool, input, .. } = outcome else {
        panic!("the gated tool must suspend the run, got {outcome:?}");
    };
    assert_eq!(tool, "issue_refund");
    assert_eq!(input, json!({ "amount": 500 }));
    assert_eq!(
        issued.load(Ordering::SeqCst),
        0,
        "a suspended tool must NOT have run, the whole point is that no money moved"
    );

    // A run that stops to ask permission must SAY so in the trail. Found by a live probe:
    // the first version of this flow suspended before emitting any step at all, so a
    // reviewer had no record that the run had ever paused, and identity assertions written
    // over that empty trail passed while proving nothing.
    let suspended_steps = recorder.steps();
    assert!(
        !suspended_steps.is_empty(),
        "the suspension itself must be recorded, not just the work around it"
    );
    let note = suspended_steps
        .iter()
        .find(|s| s.title == "Suspended for a decision")
        .expect("the trail must name the pause");
    assert!(
        note.note
            .as_deref()
            .unwrap_or_default()
            .contains("issue_refund"),
        "the record must name what it paused on: {:?}",
        note.note
    );
    assert_eq!(note.run_id.as_deref(), Some("support-42"));

    // Park it across a process boundary, exactly as a real approval queue would.
    let bytes = serde_json::to_string(&session.checkpoint()).expect("checkpoint serializes");
    drop(session);
    let restored: polarstrike_agentic::session::SessionCheckpoint =
        serde_json::from_str(&bytes).expect("checkpoint loads");
    let mut resumed = AgenticSession::resume(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        restored,
    );

    // The human approved. Run it ungated this time; it lands back on the pending call.
    let outcome = runner.run(&mut resumed).await;
    assert_eq!(
        outcome.output().map(String::as_str),
        Some("refunded"),
        "the approved run must finish, got {outcome:?}"
    );
    assert_eq!(
        issued.load(Ordering::SeqCst),
        1,
        "the effect happens exactly once, after approval"
    );
}

// ---------------------------------------------------------------------------------------
// The transcript does not depend on which tool finished first
// ---------------------------------------------------------------------------------------

/// A tool whose name says how long it takes, so completion order can be forced to differ
/// from call order.
struct Slow {
    name: &'static str,
    yields: usize,
}

#[tool_async_trait]
impl Tool for Slow {
    fn name(&self) -> &str {
        self.name
    }
    fn catalog_line(&self) -> String {
        format!("{} {{}} -> a lookup", self.name)
    }
    async fn invoke(&self, _input: &Value, _context: &ToolContext<'_>) -> Result<Value, ToolError> {
        for _ in 0..self.yields {
            tokio::task::yield_now().await;
        }
        Ok(json!({ "from": self.name }))
    }
}

/// A provider that replays a fixed script, so the only thing that can vary between two runs
/// is the framework.
struct Scripted(std::sync::Mutex<Vec<&'static str>>);

#[provider_async_trait]
impl Provider for Scripted {
    fn id(&self) -> &str {
        "scripted"
    }
    async fn chat(
        &self,
        params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let reply = self.0.lock().expect("script lock").remove(0);
        Ok(ChatReply::new(reply).served_by(self.id(), &params.model))
    }
}

/// Two runs over the same inputs produce a byte-identical transcript, even though the tools
/// in the batch finish in the opposite order from the one they were called in.
///
/// The crate leans on this in three places at once, a prompt cache only hits if the prefix
/// repeats byte for byte, a replay only reproduces a run if the transcript does, and a diffed
/// audit trail is noise if two identical runs differ, and `runner.rs` names it as the reason
/// `join_all` is used instead of anything that yields results as they complete. Nothing
/// asserted it.
///
/// `slow` is called FIRST and finishes LAST. A runner that appended results in completion
/// order would put `fast` first, which is still a correct-looking run: same tools, same
/// evidence, same conclusion, different bytes. That is the failure this catches, and it is
/// invisible to any assertion about the outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_runs_over_the_same_inputs_produce_the_same_transcript_byte_for_byte() {
    async fn transcript() -> (Vec<String>, Vec<String>) {
        let provider = Scripted(std::sync::Mutex::new(vec![
            r#"{"action":"tools","calls":[{"tool":"slow","input":{}},{"tool":"fast","input":{}}]}"#,
            r#"{"action":"conclude","answer":"done"}"#,
        ]));
        let registry = ToolRegistry::new()
            .register(Slow {
                name: "slow",
                yields: 32,
            })
            .register(Slow {
                name: "fast",
                yields: 0,
            });
        let recorder = InMemoryRecorder::new();
        let caller = Caller::new("determinism");
        let mut session = AgenticSession::new(
            SessionConfig::new(
                JsonProtocol::new(TextAnswer::new()).with_tool_names(["slow", "fast"]),
            ),
            vec![Message::system("contract"), Message::user("go")],
        );
        let outcome = Runner::new(
            &provider,
            &registry,
            ChatParams::new("m"),
            RunContext::new(&caller, &recorder),
        )
        .run(&mut session)
        .await;
        assert!(
            matches!(outcome, RunOutcome::Finished { .. }),
            "{outcome:?}"
        );

        let messages = session
            .messages()
            .iter()
            .map(|message| format!("{:?}|{}", message.role, message.content))
            .collect();
        // The durable trail too, minus the two fields that are timing by definition.
        let steps = recorder
            .steps()
            .iter()
            .map(|step| {
                format!(
                    "{}|{:?}|{:?}|{}|{:?}",
                    step.seq, step.kind, step.tool, step.title, step.note
                )
            })
            .collect();
        (messages, steps)
    }

    let (first_messages, first_steps) = transcript().await;
    let (second_messages, second_steps) = transcript().await;

    assert_eq!(
        first_messages, second_messages,
        "two runs over identical inputs produced different transcripts - a prompt cache \
         cannot hit across them, a replay cannot reproduce them, and a diffed audit trail \
         is noise"
    );
    assert_eq!(
        first_steps, second_steps,
        "and the durable trail must match too"
    );

    // ...and the order is CALL order, not completion order. `slow` yields 32 times before
    // answering and `fast` answers immediately, so a runner that appended as results arrived
    // would have put `fast` first.
    let slow_at = first_messages
        .iter()
        .position(|message| message.contains("\"from\":\"slow\""))
        .expect("the slow tool's result must be in the transcript");
    let fast_at = first_messages
        .iter()
        .position(|message| message.contains("\"from\":\"fast\""))
        .expect("the fast tool's result must be in the transcript");
    assert!(
        slow_at < fast_at,
        "results must be fed in CALL order: the batch was [slow, fast] and the transcript \
         put the one that finished first in front, which makes the bytes depend on the \
         scheduler"
    );
}
