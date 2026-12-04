//! Cancellation mid-turn, asserted from outside the crate.
//!
//! Dropping a run future mid-turn is not an edge case: every driver that wraps a run in a
//! timeout or a `select!` does exactly that, and the runner itself abandons an in-flight
//! provider call on its wall-clock ceiling. The kernel's burn semantics for
//! [`Idempotency::Once`] say the slot is reserved *before* the tool executes and released
//! only for a provably-effectless failure, so a future dropped mid-execution is an
//! attempt of unknown effect and must leave the fingerprint burned. These tests pin that
//! down, plus the healthier half of the contract: everything *not* burned, the registry,
//! the session, other inputs, other runs, keeps working after the drop.

#![cfg(feature = "client")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use polarstrike_agentic::tool::{ToolDenial, tool_async_trait};
use serde_json::{Value, json};

/// An effectful tool (so [`Idempotency::Once`] applies) that parks forever when asked to,
/// so a test can drop the dispatch future at a known point *inside* the tool. The tool
/// never observes the cancellation, there is no cancellation hook, which is exactly why
/// the burned slot is the only safe accounting for an abandoned effect.
struct ParkingWrite {
    started: Arc<AtomicUsize>,
    completed: Arc<AtomicUsize>,
}

#[tool_async_trait]
impl Tool for ParkingWrite {
    fn name(&self) -> &str {
        "provision_host"
    }
    fn catalog_line(&self) -> String {
        "provision_host {\"host\":\"<id>\"} → provisions the host exactly once".into()
    }
    fn safety(&self) -> Safety {
        Safety::Effectful
    }
    async fn invoke(&self, input: &Value, _context: &ToolContext<'_>) -> Result<Value, ToolError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        if input.get("park").and_then(Value::as_bool).unwrap_or(false) {
            std::future::pending::<()>().await;
        }
        self.completed.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "provisioned": true }))
    }
}

/// Spin until the tool has actually entered execution, yielding so the future under test
/// keeps being polled. Atomics + `yield_now` rather than a sync primitive, to stay inside
/// the tokio features the crate already builds with.
async fn until_started(started: &AtomicUsize) {
    while started.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
}

/// Guards the burn semantics under the one path no sequential test reaches: the dispatch
/// future is DROPPED while the tool is mid-execution, so the release path at the end of
/// `dispatch` never runs. The reservation made before execution must survive as a burned
/// slot (the effect may have landed; a repeat could double-fire), while the registry
/// itself stays fully serviceable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dispatch_dropped_mid_execution_burns_the_once_slot_and_leaves_the_registry_healthy() {
    let started = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));
    let registry = Arc::new(
        ToolRegistry::new()
            .allow_effectful()
            .register(ParkingWrite {
                started: Arc::clone(&started),
                completed: Arc::clone(&completed),
            }),
    );
    let caller = Caller::new("run-cancelled");

    let task = {
        let registry = Arc::clone(&registry);
        let caller = caller.clone();
        tokio::spawn(async move {
            registry
                .dispatch("provision_host", &json!({ "park": true, "id": 1 }), &caller)
                .await
        })
    };
    until_started(&started).await;
    task.abort();
    match task.await {
        Err(join_error) => assert!(join_error.is_cancelled(), "{join_error}"),
        Ok(result) => panic!("a parked dispatch completed: {result:?}"),
    }

    // The slot stays burned: the invocation was an attempt of unknown effect, so the
    // exact repeat is refused, and refused BEFORE the tool, so it cannot re-fire.
    let error = registry
        .dispatch("provision_host", &json!({ "park": true, "id": 1 }), &caller)
        .await
        .expect_err("the repeat of a cancelled Once invocation must be refused");
    assert_eq!(error.kind(), &ToolDenial::NotRepeatable, "{error}");
    assert!(!error.is_retryable());
    assert_eq!(
        started.load(Ordering::SeqCst),
        1,
        "the refused repeat reached execution"
    );

    // Only the fingerprint burned, the registry did not: a distinct invocation under the
    // same run still executes to completion.
    let out = registry
        .dispatch(
            "provision_host",
            &json!({ "park": false, "id": 2 }),
            &caller,
        )
        .await
        .expect("a distinct invocation still runs after the drop");
    assert_eq!(out["provisioned"], json!(true));
    assert_eq!(completed.load(Ordering::SeqCst), 1);

    // And the documented reclaim path still works. Retiring the run re-opens ALL its
    // slots, including the cancelled one, which is why the docs say to retire only
    // truly finished runs.
    let error = registry
        .dispatch(
            "provision_host",
            &json!({ "park": false, "id": 2 }),
            &caller,
        )
        .await
        .expect_err("a completed Once invocation refuses its repeat");
    assert_eq!(error.kind(), &ToolDenial::NotRepeatable, "{error}");
    registry.forget_run("run-cancelled");
    registry
        .dispatch(
            "provision_host",
            &json!({ "park": false, "id": 2 }),
            &caller,
        )
        .await
        .expect("a retired run's slots are reclaimed");
    assert_eq!(completed.load(Ordering::SeqCst), 2);
}

/// A provider that replays scripted replies (concluding once the script runs out), so the
/// runner can be driven without any network.
struct Scripted(std::sync::Mutex<Vec<String>>);

impl Scripted {
    fn new<I: IntoIterator<Item = &'static str>>(replies: I) -> Self {
        Self(std::sync::Mutex::new(
            replies.into_iter().map(str::to_string).collect(),
        ))
    }
}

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
        let mut replies = self.0.lock().expect("script lock");
        let content = if replies.is_empty() {
            r#"{"action":"conclude","answer":"done"}"#.to_string()
        } else {
            replies.remove(0)
        };
        Ok(ChatReply::new(content)
            .with_usage(1, 1)
            .served_by(self.id(), &params.model))
    }
}

/// Guards the whole-run drop: a `Runner::run` future abandoned while its tool is
/// mid-execution (the shape every driver-side timeout produces) must leave a session that
/// is still coherent, it still awaits exactly the tool it dispatched, accepts its result,
/// and can be driven to a validated finish, while the cancelled invocation's Once slot
/// stays burned and a fresh run under a fresh run id completes normally.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_future_dropped_mid_tool_leaves_a_coherent_session_and_a_fresh_run_completes() {
    let started = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));
    let registry = ToolRegistry::new()
        .allow_effectful()
        .register(ParkingWrite {
            started: Arc::clone(&started),
            completed: Arc::clone(&completed),
        });
    let provider = Scripted::new([
        r#"{"action":"tool","tool":"provision_host","input":{"park":true,"id":1}}"#,
        r#"{"action":"conclude","answer":"wrapped up"}"#,
    ]);
    let caller = Caller::new("run-abandoned");
    let recorder = InMemoryRecorder::new();
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        vec![Message::system("contract"), Message::user("grounding")],
    );

    {
        let runner = Runner::new(
            &provider,
            &registry,
            ChatParams::new("m"),
            RunContext::new(&caller, &recorder),
        );
        let run = runner.run(&mut session);
        tokio::pin!(run);
        tokio::select! {
            outcome = &mut run => panic!("the run completed although its tool never returns: {outcome:?}"),
            () = until_started(&started) => {}
        }
        // The pinned run future drops here, mid `provision_host`, before any result was
        // fed back to the session.
    }
    assert_eq!(started.load(Ordering::SeqCst), 1);
    assert_eq!(
        completed.load(Ordering::SeqCst),
        0,
        "the dropped tool must not have completed"
    );

    // The session is coherent, not merely alive: it still awaits exactly the invocation
    // it dispatched, so feeding a result for it continues the loop instead of erroring,
    // and the loop can then be driven to a validated finish by hand.
    let turn = session
        .feed_tool_result(
            json!({ "error": "the driver abandoned this invocation" }),
            None,
        )
        .expect("the session still awaits the tool it dispatched");
    assert!(matches!(turn, Turn::CallModel), "{turn:?}");
    match session
        .feed_model_reply(ModelReply::new(
            r#"{"action":"conclude","answer":"wrapped up"}"#,
            1,
            1,
        ))
        .expect("the session is still drivable")
    {
        Turn::Finished { output } => assert_eq!(output, "wrapped up"),
        other => panic!("expected a finish, got {other:?}"),
    }

    // The cancelled invocation's slot is burned for its run: the identical dispatch under
    // the same run id is refused without re-executing.
    let error = registry
        .dispatch("provision_host", &json!({ "park": true, "id": 1 }), &caller)
        .await
        .expect_err("the cancelled invocation must not repeat within its run");
    assert_eq!(error.kind(), &ToolDenial::NotRepeatable, "{error}");
    assert_eq!(started.load(Ordering::SeqCst), 1);

    // And the estate is not poisoned: a fresh run against the same registry completes.
    let fresh_provider = Scripted::new([r#"{"action":"conclude","answer":"fresh"}"#]);
    let fresh_caller = Caller::new("run-fresh");
    let mut fresh_session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        vec![Message::system("contract"), Message::user("grounding")],
    );
    let outcome = Runner::new(
        &fresh_provider,
        &registry,
        ChatParams::new("m"),
        RunContext::new(&fresh_caller, &recorder),
    )
    .run(&mut fresh_session)
    .await;
    match outcome {
        RunOutcome::Finished { output, .. } => assert_eq!(output, "fresh"),
        other => panic!("a fresh run after a cancellation must complete: {other:?}"),
    }
}

/// A gate that suspends must not burn the at-most-once slot of the tool it held.
///
/// This is the interaction between the two mechanisms above, and it decides whether
/// human-in-the-loop works at all for the tools it exists for. Gating is for **effectful**
/// tools, and an effectful tool defaults to [`Idempotency::Once`]. The slot is reserved
/// *before* execution, deliberately, so a concurrent duplicate is refused rather than both
/// firing, and a dropped dispatch leaves it burned, because an attempt of unknown effect
/// must not be retried.
///
/// A suspension is the opposite case and must be told apart from it: nothing was dispatched,
/// so nothing is of unknown effect. If suspending burned the slot, the approval that follows
/// would be refused as a duplicate, and the flow would fail in the least visible way, the
/// human says yes, and the refund never happens.
///
/// The obvious test is the one that already exists a layer up, and it does not carry this:
/// its tool is `ReadOnly`, so `Idempotency::Repeatable` applies and the ledger is never
/// consulted. The reservation only happens for `Once`.
#[tokio::test]
async fn a_suspended_call_does_not_burn_the_slot_the_approval_needs() {
    use polarstrike_agentic::agentic_runner::GatedBuilderRun;

    let issued = Arc::new(AtomicUsize::new(0));
    let provider = Scripted::new([
        r#"{"action":"tool","tool":"issue_refund","input":{"amount":500}}"#,
        // The model asks again, byte-identically, after seeing the result. This is the
        // CONTROL: it makes the ledger answer out loud. Without it a test that never
        // consults the ledger passes whether the slot is live or not -- and if
        // `effectful()` stopped setting `Once`, the claim below about the suspension
        // would be about nothing at all.
        r#"{"action":"tool","tool":"issue_refund","input":{"amount":500}}"#,
        r#"{"action":"conclude","answer":"refunded"}"#,
    ]);
    let caller = Caller::new("approval-1");
    let recorder = InMemoryRecorder::new();

    let agent = |counter: Arc<AtomicUsize>| {
        AgenticBuilder::text(
            &provider,
            ChatParams::new("m"),
            RunContext::new(&caller, &recorder),
        )
        .allow_effectful()
        .tool(
            TypedTool::new(
                "issue_refund",
                "issue_refund (amount) -> issues a refund",
                json!({"type": "object"}),
                move |_input: Value, _ctx| {
                    let counter = Arc::clone(&counter);
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        Ok(json!({ "status": "issued" }))
                    }
                },
            )
            .effectful(),
        )
    };

    let parked = match agent(Arc::clone(&issued))
        .ask_gated("refund order 7", &mut |tool, _input| match tool {
            "issue_refund" => ToolGate::Suspend,
            _ => ToolGate::Execute,
        })
        .await
    {
        GatedBuilderRun::Suspended { session, .. } => session.checkpoint(),
        other => panic!("an effectful tool behind a gate must suspend: {other:?}"),
    };
    assert_eq!(
        issued.load(Ordering::SeqCst),
        0,
        "nothing moved while the decision was pending"
    );

    // The human says yes, in another process.
    let wire = serde_json::to_string(&parked).expect("a checkpoint serializes");
    let restored: SessionCheckpoint = serde_json::from_str(&wire).expect("and comes back");
    let outcome = agent(Arc::clone(&issued)).resume(restored).await;

    assert!(
        matches!(outcome, RunOutcome::Finished { ref output, .. } if output == "refunded"),
        "the approved run must reach its conclusion. A burned slot would surface here as a \
         `not_repeatable` refusal fed back as evidence, and the run would conclude something \
         else entirely: {outcome:?}"
    );
    assert_eq!(
        issued.load(Ordering::SeqCst),
        1,
        "the approved call ran exactly once. Two claims at once: the suspension reserved \
         nothing, because nothing was dispatched -- and the model's identical second \
         request WAS refused by the ledger, which is what proves the slot was live \
         rather than irrelevant"
    );
}
