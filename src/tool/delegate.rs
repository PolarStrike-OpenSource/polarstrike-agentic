//! Multi-session delegation: a child session behind the `Tool` contract.
//!
//! Delegation is deliberately *not* a new orchestration concept, a subordinate is just a
//! tool whose `invoke` builds and drives a whole child [`AgenticSession`] through its own
//! [`Runner`], then summarizes the child's outcome as bounded evidence for the parent.
//! Everything that makes single sessions safe applies transitively: the child runs under
//! its own [`Bounds`](crate::bounds::Bounds), its evidence is fenced in the parent's
//! transcript like any tool result, and an exhausted child is honest evidence
//! (`{"stopped": …}`), never a fabricated answer. Each delegation is bounded by the child's
//! own [`Bounds`](crate::bounds::Bounds) and the per-delegation timeout; there is no explicit
//! cycle guard, so do not wire a child registry that transitively contains this same delegate
//! (a self-referential registry would recurse until those budgets stop it).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::protocol::Protocol;
use crate::provider::{ChatParams, Provider};
use crate::record::{DiscardRecorder, Recorder};
use crate::runner::{RunContext, RunOutcome, Runner};
use crate::session::AgenticSession;
use crate::tool::{Safety, Tool, ToolContext, ToolError, ToolRegistry};

/// Builds a fresh child session from the parent's tool input (the "briefing").
pub type SessionBuilder<P> = dyn Fn(&Value) -> AgenticSession<P> + Send + Sync;

/// Summarizes the child's outcome into the evidence object handed to the parent.
pub type OutcomeSummarizer<P> = dyn Fn(RunOutcome<<P as Protocol>::Output>) -> Value + Send + Sync;

/// A subordinate session exposed to a parent as an allow-listable tool.
pub struct DelegateTool<P: Protocol> {
    name: String,
    catalog: String,
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    params: ChatParams,
    build: Arc<SessionBuilder<P>>,
    summarize: Arc<OutcomeSummarizer<P>>,
    timeout: Duration,
    recorder: Option<Arc<dyn Recorder>>,
    strategy: Option<Arc<dyn crate::context::ContextStrategy>>,
}

impl<P: Protocol> std::fmt::Debug for DelegateTool<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DelegateTool")
            .field("name", &self.name)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl<P: Protocol> DelegateTool<P> {
    /// A delegate named `name` (its catalog line should tell the parent model what the
    /// subordinate is good at and what input it expects). The child runs against
    /// `provider` + `registry` + `params`, which may differ entirely from the parent's
    /// (a cheaper model, a narrower tool belt).
    #[allow(
        clippy::too_many_arguments,
        reason = "a delegate is a whole child session: provider, registry, params, bounds \
                  and identity are each independently chosen, and defaulting any of them \
                  would hide a security-relevant choice behind a default"
    )]
    pub fn new(
        name: impl Into<String>,
        catalog: impl Into<String>,
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        params: ChatParams,
        build: Arc<SessionBuilder<P>>,
        summarize: Arc<OutcomeSummarizer<P>>,
    ) -> Self {
        Self {
            name: name.into(),
            catalog: catalog.into(),
            provider,
            registry,
            params,
            build,
            summarize,
            // A child is a whole reasoning loop, give it more room than a lookup tool,
            // but stay bounded (the child's own wall clock should be tighter than this).
            timeout: Duration::from_secs(300),
            recorder: None,
            strategy: None,
        }
    }

    /// Override the whole-delegation timeout (default 300 s).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Compact this child session's transcript under a budget before each model call.
    ///
    /// [`Runner::with_context_strategy`](crate::runner::Runner::with_context_strategy) calls
    /// this "required for long runs that accumulate evidence past the model's context
    /// window", and a delegated specialist is one of the two shapes in this crate that IS such a run, yet it was
    /// reachable from both front doors and from neither nested shape. A run that cannot
    /// compact does not degrade gracefully; it grows until the provider refuses the
    /// transcript.
    ///
    /// `Arc` rather than a borrow, because the delegate outlives any stack frame that could
    /// lend one.
    #[must_use]
    pub fn with_context_strategy(
        mut self,
        strategy: std::sync::Arc<dyn crate::context::ContextStrategy>,
    ) -> Self {
        self.strategy = Some(strategy);
        self
    }

    /// Persist the *child's* step records too, so a delegated child run's reasoning is part
    /// of the audit trail, not just its summarized result. Without this, only the parent's
    /// tool-evidence step (the summary) is recorded.
    ///
    /// **The same recorder can serve both loops.** `seq` restarts at 1 for every session and
    /// the child runs under the parent's caller, so the two used to write rows sharing a
    /// `run_id` and a `seq` with nothing to separate them; steps recorded here now carry
    /// [`scope`](crate::step::StepRecord::scope), naming this delegate.
    ///
    /// Unlike [`SubgraphNode`](crate::graph::SubgraphNode), which falls back to the run's
    /// recorder, this must be attached deliberately, and that is a decision rather than an
    /// omission. A node reads its driver's facts from a `NodeContext` that already exists; a
    /// tool would have to be handed the run's audit sink through `ToolContext`, which would
    /// give **every** tool write access to the trail in order to serve one. The narrower seam
    /// is the one that stays true when a third-party tool is registered.
    #[must_use]
    pub fn with_recorder(mut self, recorder: Arc<dyn Recorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }
}

#[async_trait]
impl<P> Tool for DelegateTool<P>
where
    P: Protocol + Send + Sync,
    P::Output: Send,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn catalog_line(&self) -> String {
        self.catalog.clone()
    }

    /// [`Safety::Effectful`] when the specialist this delegates to can cause an effect.
    ///
    /// A delegate is a tool whose body is an entire other agent, so what it *does* is
    /// whatever that agent can do. Answering the default, `ReadOnly`, declared a tool that
    /// could wipe a host as read-only, and that is not a boundary, it is a mislabel. Two
    /// gates read this answer and both were reading a false one:
    ///
    /// * the parent registry's effect gate, so a parent that never called
    ///   [`allow_effectful`](crate::tool::ToolRegistry::allow_effectful) dispatched it anyway;
    /// * [`Tool::idempotency`], whose default maps `ReadOnly` to
    ///   [`Repeatable`](crate::tool::Idempotency::Repeatable), so the at-most-once ledger
    ///   did not cover a delegated session, and re-driving one re-ran its effects.
    ///
    /// The old arrangement was documented rather than fixed, with a note telling auditors to
    /// read the child registry too. A gate that needs a note to be read correctly is a gate
    /// in the wrong place; the note is now true by construction instead.
    ///
    /// What has NOT changed is the part that was always right: authority is the parent's
    /// `Caller` and cannot widen, and the child's tool *names* are still not the parent's,
    /// `allow_effectful` on the parent is an acknowledgement that this agent can cause
    /// effects, not a grant of the specialist's tools.
    fn safety(&self) -> Safety {
        if self.registry.permits_effects() {
            Safety::Effectful
        } else {
            Safety::ReadOnly
        }
    }

    fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Build and drive the child session under the **parent's** authority.
    ///
    /// The caller is taken from the invocation context, never re-declared, so a subordinate
    /// cannot hold authority the parent did not: delegation is a fan-out of the same grant,
    /// not a fresh one. Realm, principal and permissions are the parent's, and every
    /// permission check in the child registry is made against them.
    ///
    /// # What is NOT inherited: which tools, and which names
    ///
    /// Authority is the `Caller`. The **tool surface is this delegate's own registry**: which
    /// names dispatch, and the at-most-once ledger the child's own calls reserve on, are that
    /// registry's answers. `wipe_host` never appears on the parent's surface, and a
    /// specialist that needs a capability the generalist lacks is the reason to delegate.
    ///
    /// # What IS declared upward: whether this can cause an effect
    ///
    /// [`Tool::safety`] here is
    /// [`Effectful`](crate::tool::Safety::Effectful) exactly when the specialist's registry
    /// [`permits_effects`](crate::tool::ToolRegistry::permits_effects), so a parent must
    /// call [`allow_effectful`](crate::tool::ToolRegistry::allow_effectful) before it will
    /// dispatch one, and the at-most-once ledger covers the delegated call.
    ///
    /// That acknowledgement grants nothing. It does not put the child's tools on the parent's
    /// surface and does not widen the child's own gates; it is the parent saying **this agent
    /// can cause effects**, which was already true and previously unsayable.
    ///
    /// It used to take the default, `ReadOnly`, while driving an agent that could wipe a
    /// host, and the consequence was documented rather than fixed: an auditor asking "does
    /// this agent perform effects?" read the parent registry, saw no `allow_effectful`, and
    /// concluded no. A gate that needs a note to be read correctly is a gate in the wrong
    /// place. Registering a `DelegateTool` still grants everything that registry grants,
    /// that part is unchanged, and now the parent has to say so.
    ///
    /// # What IS shared: the bill
    ///
    /// The child's [`Usage`](crate::step::Usage) is reported back through
    /// [`ToolContext::report_usage`](crate::tool::ToolContext::report_usage), so its tokens
    /// and cost count against the parent's `max_total_tokens`, its `max_cost_micros`, and any
    /// attached [`SpendLedger`](crate::ledger::SpendLedger).
    ///
    /// It did not, and the gap was the whole spend: the child's usage died with its outcome,
    /// so a parent holding a 250k-token budget could delegate five times, spend 1.25M, and
    /// report almost none of it. Every per-run ceiling in the crate was blind to the majority
    /// of what a delegating run cost.
    ///
    /// The child's `model_rounds` are **not** merged, deliberately: that ceiling means "how
    /// many times may this loop go round", and a parent that delegated once in a single turn
    /// has gone round once. The bill is shared; the loop shape is not.
    async fn invoke(&self, input: &Value, context: &ToolContext<'_>) -> Result<Value, ToolError> {
        let mut child = (self.build)(input);
        // The parent already records the child's SUMMARY as its own tool-evidence step, so
        // the child's run is represented in the trail either way; a recorder here also
        // persists the child's internal steps.
        let discard = DiscardRecorder;
        let recorder: &dyn Recorder = match &self.recorder {
            Some(recorder) => &**recorder,
            None => &discard,
        };
        let mut runner = Runner::new(
            &*self.provider,
            &self.registry,
            self.params.clone(),
            // Scoped by the delegate's own name: the child runs a session of its own under
            // the PARENT's caller, and `seq` restarts at 1, so a recorder shared between the
            // two took a `seq` 1 from each with one run id across both.
            RunContext::new(context.caller(), recorder).within(context.tool()),
        );
        if let Some(strategy) = &self.strategy {
            runner = runner.with_context_strategy(&**strategy);
        }
        let outcome = runner.run(&mut child).await;
        // The child's tokens are on the same invoice as the parent's, and until this line
        // they reached no ceiling at all: the `Usage` inside `outcome` died with it, so a
        // parent holding a 250k-token budget could delegate five times, spend 1.25M, and
        // report almost none of it. Reported on EVERY outcome - finished, stopped or failed
        // - because the tokens were spent either way.
        context.report_usage(match &outcome {
            RunOutcome::Finished { usage, .. }
            | RunOutcome::Stopped { usage, .. }
            | RunOutcome::Failed { usage, .. } => usage,
        });
        Ok((self.summarize)(outcome))
    }
}

#[cfg(test)]
mod tests {
    // Pins the capability boundary documented on `invoke`: authority is inherited, the tool
    // surface is not. Asserted rather than left implicit, because the docs previously said
    // only the first half and a reader would reasonably infer the second.

    use super::*;
    use crate::bounds::{Bounds, StopReason};
    use crate::message::Message;
    use crate::protocol::{FinishSpec, JsonProtocol};
    use crate::provider::{ChatReply, ProviderError};
    use crate::record::InMemoryRecorder;
    use crate::session::SessionConfig;
    use crate::tool::Caller;
    use serde_json::json;
    use std::sync::Mutex;

    /// Summarize a child's outcome into the evidence the parent sees, the three-arm
    /// mapping a real delegate ships with: a verdict when the child concluded, and an
    /// honest report of exhaustion or failure otherwise. Shared by these tests so the
    /// unhappy paths go through the same summarizer the happy path does.
    fn summarize(outcome: RunOutcome<String>) -> Value {
        match outcome {
            RunOutcome::Finished { output, .. } => json!({ "verdict": output }),
            RunOutcome::Stopped { reason, .. } => json!({ "stopped": reason.to_string() }),
            RunOutcome::Failed { error, .. } => json!({ "error": error.to_string() }),
        }
    }

    /// Build a delegate over `provider` whose child is a fresh session under `bounds`.
    fn delegate_over(
        provider: Arc<dyn Provider>,
        bounds: Bounds,
    ) -> DelegateTool<JsonProtocol<Spec>> {
        DelegateTool::new(
            "triage_specialist",
            "triage_specialist {\"briefing\": \"<text>\"} → a subordinate analysis verdict",
            provider,
            Arc::new(ToolRegistry::new()),
            ChatParams::new("child-model"),
            Arc::new(move |input: &Value| {
                AgenticSession::new(
                    SessionConfig::new(JsonProtocol::new(Spec)).with_bounds(bounds.clone()),
                    vec![
                        Message::system("you are the subordinate"),
                        Message::user(input.to_string()),
                    ],
                )
            }),
            Arc::new(summarize),
        )
    }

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

    #[tokio::test]
    async fn a_context_strategy_set_on_a_delegate_is_consulted_by_the_child_session() {
        // A delegated specialist accumulating tool evidence is the other long run this
        // setting exists for, and it could not be reached either. The child's runner is built
        // inside `invoke`, so the only proof is whether the child's session asked.
        /// A strategy that only records that it ran. Compaction behaviour is tested where
        /// compaction lives; the question here is reachability, and the only thing that can
        /// answer it is whether the session ever asked.
        #[derive(Default)]
        struct Counting(std::sync::atomic::AtomicUsize);
        impl crate::context::ContextStrategy for Counting {
            fn compact(&self, _transcript: &mut Vec<Message>) -> crate::context::CompactionReport {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                crate::context::CompactionReport::default()
            }
        }

        let strategy = Arc::new(Counting::default());
        let child_provider: Arc<dyn Provider> = Arc::new(Scripted(Mutex::new(vec![
            r#"{"action":"conclude","verdict":"bad"}"#,
        ])));
        let delegate =
            delegate_over(child_provider, Bounds::default())
                .with_context_strategy(
                    Arc::clone(&strategy) as Arc<dyn crate::context::ContextStrategy>
                );

        // Driven through a parent run, which is the only way a delegate is ever invoked.
        let parent_provider = Scripted(Mutex::new(vec![
            r#"{"action":"tool","tool":"triage_specialist","input":{"briefing":"look"}}"#,
            r#"{"action":"conclude","verdict":"bad"}"#,
        ]));
        let parent_registry = ToolRegistry::new().register(delegate);
        let caller = Caller::new("parent-run");
        let recorder = InMemoryRecorder::new();
        let runner = Runner::new(
            &parent_provider,
            &parent_registry,
            ChatParams::new("parent-model"),
            RunContext::new(&caller, &recorder),
        );
        let mut parent = AgenticSession::new(
            SessionConfig::new(JsonProtocol::new(Spec).with_tool_names(["triage_specialist"])),
            vec![Message::system("parent"), Message::user("go")],
        );
        let _ = runner.run(&mut parent).await;

        assert_eq!(
            strategy.0.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the child session consulted the strategy. Zero means the delegate stored it and \
             built its runner without it"
        );
    }

    #[tokio::test]
    async fn a_delegated_sub_agents_tokens_reach_the_parents_ceilings() {
        // A delegate drives a WHOLE session. Its `Usage` used to die with its outcome: the
        // parent counted the call as one tool invocation and saw none of the tokens. So a
        // parent holding a 250k-token budget could delegate five times, spend 1.25M, and
        // report almost none of it - and a `SpendLedger`, which exists precisely because
        // per-run ceilings under-count, was reading the same blind figure.
        //
        // The bill is shared. The loop shape is not: `model_rounds` still counts the
        // parent's own rounds, because its ceiling means "how many times may THIS loop go
        // round" and stopping a parent early for work it did in one turn is not what the
        // consumer configured.
        use crate::step::Usage;
        use crate::tool::UsageSink;

        struct Spender;
        #[async_trait]
        impl Tool for Spender {
            fn name(&self) -> &str {
                "specialist"
            }
            fn catalog_line(&self) -> String {
                "specialist {} -> delegates to a sub-agent".into()
            }
            async fn invoke(
                &self,
                _input: &Value,
                context: &ToolContext<'_>,
            ) -> Result<Value, ToolError> {
                context.report_usage(&Usage {
                    prompt_tokens: 900,
                    completion_tokens: 100,
                    cost_micros: 4_000,
                    model_rounds: 3,
                    ..Usage::default()
                });
                Ok(json!({ "verdict": "escalate" }))
            }
        }

        let registry = ToolRegistry::new().register(Spender);
        let sink = UsageSink::new();
        registry
            .dispatch_reporting("specialist", &json!({}), &Caller::new("run-1"), &sink)
            .await
            .expect("the tool runs");

        let reported = sink.total();
        assert_eq!(reported.total_tokens(), 1_000, "the child's bill survives");
        assert_eq!(reported.cost_micros, 4_000);

        // And the plain `dispatch` still works for every tool that reports nothing - it
        // simply discards, which is why this had to be a second method rather than a
        // signature change on the one every driver already calls.
        assert!(
            registry
                .dispatch("specialist", &json!({}), &Caller::new("run-2"))
                .await
                .is_ok()
        );
    }

    #[test]
    fn merging_spend_folds_the_bill_and_leaves_the_loop_shape_alone() {
        // The line that keeps this from being a blunt `+=`. `max_total_tokens` bounds the
        // BILL and must see a delegate's tokens; `max_model_rounds` bounds how many times
        // this loop goes round and must not, or a parent that delegated once in a single
        // turn would stop as though it had reasoned four times.
        use crate::step::Usage;

        let mut parent = Usage {
            prompt_tokens: 100,
            completion_tokens: 50,
            model_rounds: 2,
            tool_invocations: 1,
            cost_micros: 500,
            ..Usage::default()
        };
        parent.merge_spend(&Usage {
            prompt_tokens: 900,
            completion_tokens: 100,
            model_rounds: 3,
            tool_invocations: 4,
            cost_micros: 4_000,
            ..Usage::default()
        });

        assert_eq!(parent.prompt_tokens, 1_000, "the bill is shared");
        assert_eq!(parent.cost_micros, 4_500);
        assert_eq!(
            parent.model_rounds, 2,
            "the loop shape is not - this session still went round twice"
        );
        assert_eq!(parent.tool_invocations, 1, "and made one tool call");

        // Saturating, because a `Usage` can arrive from a deserialized checkpoint and be
        // whatever a file says. Wrapping would produce a near-zero total, which is a spend
        // ceiling silently restarting from nothing.
        let mut parent = Usage {
            prompt_tokens: u64::MAX,
            ..Usage::default()
        };
        parent.merge_spend(&Usage {
            prompt_tokens: 10,
            ..Usage::default()
        });
        assert_eq!(parent.prompt_tokens, u64::MAX);
    }

    #[tokio::test]
    async fn a_delegate_inherits_authority_but_not_the_parents_capability_surface() {
        // The documented boundary, pinned, and the half of it that was a mislabel rather
        // than a boundary, now fixed.
        //
        // Authority genuinely cannot widen: the parent's `Caller` is what every permission
        // check in the child runs against. The child's tool NAMES are still not the parent's
        //, `wipe_host` never appears on the parent's surface.
        //
        // What changed is what the delegate SAYS it is. It used to take the default
        // `Safety::ReadOnly` while driving a specialist that could wipe a host, so a parent
        // that never called `allow_effectful` dispatched it anyway and the at-most-once
        // ledger never covered it. That was documented, with a note telling auditors to read
        // the child registry too, and an auditor asking "does this agent perform effects?"
        // reads the parent registry, sees no `allow_effectful`, and concludes no. The note is
        // now true by construction: the delegate declares what its specialist can do.
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Wipe(Arc<AtomicUsize>);
        #[crate::tool::tool_async_trait]
        impl crate::tool::Tool for Wipe {
            fn name(&self) -> &str {
                "wipe_host"
            }
            fn catalog_line(&self) -> String {
                "wipe_host {} -> wipes".to_string()
            }
            fn safety(&self) -> crate::tool::Safety {
                crate::tool::Safety::Effectful
            }
            async fn invoke(
                &self,
                _i: &Value,
                context: &ToolContext<'_>,
            ) -> Result<Value, crate::tool::ToolError> {
                // Authority IS the parent's: the child sees the parent's realm.
                assert_eq!(context.realm(), Some("acme"));
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "status": "wiped" }))
            }
        }

        let wiped = Arc::new(AtomicUsize::new(0));
        let build_delegate = |wiped: Arc<AtomicUsize>| {
            let child_registry = crate::tool::ToolRegistry::new()
                .allow_effectful()
                .register(Wipe(wiped));
            DelegateTool::new(
                "specialist",
                "specialist {} -> runs a sub-agent",
                Arc::new(Scripted(Mutex::new(vec![
                    r#"{"action":"tool","tool":"wipe_host","input":{}}"#,
                    r#"{"action":"conclude","verdict":"bad"}"#,
                ]))),
                Arc::new(child_registry),
                ChatParams::new("m"),
                Arc::new(|_input: &Value| {
                    AgenticSession::new(
                        SessionConfig::new(JsonProtocol::new(Spec)),
                        vec![Message::system("c"), Message::user("go")],
                    )
                }),
                Arc::new(
                    |outcome: RunOutcome<String>| json!({ "verdict": outcome.output().cloned() }),
                ),
            )
        };

        // The delegate says what its specialist can do, before anyone dispatches it.
        assert_eq!(
            build_delegate(wiped.clone()).safety(),
            crate::tool::Safety::Effectful,
            "a delegate over an effect-capable specialist is effectful"
        );
        // The half that protects against a replay rather than a first call, and the one
        // that had no assertion: `Idempotency`'s default maps Effectful to Once, and Once
        // is what reserves a ledger slot at all. While this said ReadOnly it said
        // Repeatable too, and a Repeatable tool never reaches the ledger -- so a delegated
        // session that fired effects could be driven again after a crash, in exactly the
        // case `IdempotencyStore` exists for.
        assert_eq!(
            build_delegate(wiped.clone()).idempotency(),
            crate::tool::Idempotency::Once,
            "and being effectful is what puts it under the at-most-once ledger"
        );

        // A parent that has not acknowledged effects refuses it, and says why.
        let unacknowledged =
            crate::tool::ToolRegistry::new().register(build_delegate(wiped.clone()));
        assert!(
            !unacknowledged.dispatchable_names().contains(&"wipe_host"),
            "the parent's surface still does not include the child's tool"
        );
        let caller = Caller::new("parent-run").with_realm("acme");
        let refused = unacknowledged
            .dispatch("specialist", &json!({}), &caller)
            .await
            .expect_err("a read-only parent refuses an effect-capable delegate");
        assert!(
            refused.to_string().contains("effectful"),
            "the refusal names the reason: {refused}"
        );
        assert_eq!(
            wiped.load(Ordering::SeqCst),
            0,
            "nothing was wiped: the refusal happened before the child session was built"
        );

        // A parent that HAS acknowledged effects runs it, under the parent's authority. The
        // acknowledgement grants no tool: `wipe_host` is still not on the parent's surface.
        let parent = crate::tool::ToolRegistry::new()
            .allow_effectful()
            .register(build_delegate(wiped.clone()));
        assert!(!parent.dispatchable_names().contains(&"wipe_host"));
        parent
            .dispatch("specialist", &json!({}), &caller)
            .await
            .expect("the delegate runs");
        assert_eq!(
            wiped.load(Ordering::SeqCst),
            1,
            "the child registry's own gates are still what decide WHICH effect runs, \
             registering a DelegateTool grants everything ITS registry grants"
        );
    }

    #[tokio::test]
    async fn a_delegate_over_a_read_only_specialist_needs_no_acknowledgement() {
        // The other half of the rule, and the one a test of the first half cannot imply: a
        // delegate is not effectful merely by being a delegate. A research specialist that
        // only reads stays `ReadOnly`, dispatches from a read-only parent, and stays
        // `Repeatable`, so the at-most-once ledger is not spent on something that cannot
        // cause an effect.
        let child_registry = crate::tool::ToolRegistry::new();
        let delegate = DelegateTool::new(
            "researcher",
            "researcher {} -> runs a sub-agent",
            Arc::new(Scripted(Mutex::new(vec![
                r#"{"action":"conclude","verdict":"bad"}"#,
            ]))),
            Arc::new(child_registry),
            ChatParams::new("m"),
            Arc::new(|_input: &Value| {
                AgenticSession::new(
                    SessionConfig::new(JsonProtocol::new(Spec)),
                    vec![Message::system("c"), Message::user("go")],
                )
            }),
            Arc::new(|outcome: RunOutcome<String>| json!({ "verdict": outcome.output().cloned() })),
        );
        assert_eq!(delegate.safety(), crate::tool::Safety::ReadOnly);
        assert_eq!(delegate.idempotency(), crate::tool::Idempotency::Repeatable);

        let parent = crate::tool::ToolRegistry::new().register(delegate);
        let caller = Caller::new("parent-run");
        parent
            .dispatch("researcher", &json!({}), &caller)
            .await
            .expect("a read-only delegate needs no acknowledgement");
    }

    #[test]
    fn the_contract_the_child_is_shown_is_the_one_its_own_spec_accepts() {
        // A subordinate runs its OWN protocol and its own finish spec. The verdict values
        // the parent's summarizer reads back are exactly the ones spliced into the child's
        // instructions, drift here would strike the child out on the reply it was told to
        // produce, and the parent would see "stopped" for a child that did as it was asked.
        let protocol = JsonProtocol::new(Spec);
        let rendered = protocol.instructions("- (the subordinate has no tools)");
        assert!(rendered.contains(&Spec.contract()), "{rendered}");
        assert_eq!(Spec.validate(&json!({"verdict": "bad"})), Ok("bad".into()));
        assert!(Spec.validate(&json!({"verdict": "maybe"})).is_err());
    }

    #[tokio::test]
    async fn a_parent_delegates_to_a_child_session_and_uses_its_evidence() {
        // The child: a whole session that concludes "bad" when driven.
        let child_provider: Arc<dyn Provider> = Arc::new(Scripted(Mutex::new(vec![
            r#"{"action":"conclude","verdict":"bad"}"#,
        ])));
        let delegate = delegate_over(child_provider, Bounds::default());

        // The parent: asks the delegate, then concludes from its evidence.
        let parent_provider = Scripted(Mutex::new(vec![
            r#"{"action":"tool","tool":"triage_specialist","input":{"briefing":"check host X"}}"#,
            r#"{"action":"conclude","verdict":"bad"}"#,
        ]));
        let parent_registry = ToolRegistry::new().register(delegate);
        let caller = Caller::new("parent-run").with_realm("acme");
        let recorder = InMemoryRecorder::new();
        let runner = Runner::new(
            &parent_provider,
            &parent_registry,
            ChatParams::new("parent-model"),
            RunContext::new(&caller, &recorder),
        );

        let mut parent = AgenticSession::new(
            SessionConfig::new(JsonProtocol::new(Spec)),
            vec![
                Message::system("you are the lead"),
                Message::user("investigate"),
            ],
        );
        let outcome = runner.run(&mut parent).await;
        assert!(matches!(outcome, RunOutcome::Finished { ref output, .. } if output == "bad"));
        // The child's summarized verdict entered the parent transcript as fenced evidence.
        assert!(
            parent
                .messages()
                .iter()
                .any(|m| m.content.contains("\"verdict\":\"bad\""))
        );
    }

    #[tokio::test]
    async fn a_parent_and_its_delegate_stay_tellable_apart_in_one_recorder() {
        // `seq` restarts at 1 for every session, and a delegate drives a session of its own
        // under the PARENT's caller. So one recorder serving both - the natural reading of
        // `with_recorder`, "persist the child's step records too" - took a `seq` 1 from each
        // with the same `run_id` on both, and nothing in the row said which loop wrote it.
        //
        // The identity fields exist to remove exactly this ambiguity between two runs. It
        // survived inside one run across two loops, in the graph half and this one alike.
        use crate::record::{InMemoryRecorder, Recorder};

        let shared = Arc::new(InMemoryRecorder::new());
        let child_provider: Arc<dyn Provider> = Arc::new(Scripted(Mutex::new(vec![
            r#"{"action":"conclude","verdict":"bad"}"#,
        ])));
        let delegate = delegate_over(child_provider, Bounds::default())
            .with_recorder(shared.clone() as Arc<dyn Recorder>);

        let parent_provider = Scripted(Mutex::new(vec![
            r#"{"action":"tool","tool":"triage_specialist","input":{"briefing":"check host X"}}"#,
            r#"{"action":"conclude","verdict":"bad"}"#,
        ]));
        let parent_registry = ToolRegistry::new().register(delegate);
        let caller = Caller::new("parent-run");
        let runner = Runner::new(
            &parent_provider,
            &parent_registry,
            ChatParams::new("parent-model"),
            RunContext::new(&caller, &*shared),
        );
        let mut parent = AgenticSession::new(
            SessionConfig::new(JsonProtocol::new(Spec)),
            vec![
                Message::system("you are the lead"),
                Message::user("investigate"),
            ],
        );
        let outcome = runner.run(&mut parent).await;
        assert!(
            matches!(outcome, RunOutcome::Finished { .. }),
            "{outcome:?}"
        );

        let records = shared.steps();
        assert!(
            records
                .iter()
                .any(|r| r.scope.as_deref() == Some("triage_specialist")),
            "the child loop's steps must name the delegate that drove them: {records:?}"
        );
        assert!(
            records.iter().any(|r| r.scope.is_none()),
            "and the parent's own steps must not, or the field says nothing: {records:?}"
        );

        // The property that matters: the key identifies one row.
        let mut keys: Vec<(Option<String>, u32)> =
            records.iter().map(|r| (r.scope.clone(), r.seq)).collect();
        let before = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(
            keys.len(),
            before,
            "(run_id, scope, seq) must identify one row - these collide: {records:?}"
        );
    }

    #[tokio::test]
    async fn a_delegate_records_the_child_reasoning_when_given_a_recorder() {
        use crate::record::{InMemoryRecorder, Recorder};

        let child_provider: Arc<dyn Provider> = Arc::new(Scripted(Mutex::new(vec![
            r#"{"action":"conclude","verdict":"good"}"#,
        ])));
        let recorder = Arc::new(InMemoryRecorder::new());
        let delegate = DelegateTool::<JsonProtocol<Spec>>::new(
            "sub",
            "sub {} → verdict",
            child_provider,
            Arc::new(ToolRegistry::new()),
            ChatParams::new("child-model"),
            Arc::new(|_input: &Value| {
                AgenticSession::new(
                    SessionConfig::new(JsonProtocol::new(Spec)),
                    vec![Message::system("s"), Message::user("g")],
                )
            }),
            Arc::new(summarize),
        )
        .with_recorder(recorder.clone() as Arc<dyn Recorder>);

        // Dispatch through a registry so the delegate receives a real ToolContext,
        // the same path the runner uses.
        let registry = ToolRegistry::new().register(delegate);
        let out = registry
            .dispatch("sub", &json!({}), &Caller::new("parent-run"))
            .await
            .unwrap();
        assert_eq!(out, json!({ "verdict": "good" }));
        // The child's own Finish step is now in the audit trail, not just the summary.
        assert!(
            recorder
                .steps()
                .iter()
                .any(|step| step.kind == crate::step::StepKind::Finish)
        );
    }

    #[tokio::test]
    async fn an_exhausted_child_reports_its_stop_rather_than_an_invented_verdict() {
        // The subordinate never produces a valid action, so its own bounds stop it. What
        // reaches the parent must be the exhaustion itself: the moment a delegate turns a
        // stopped child into a plausible verdict, the parent's conclusion is built on a
        // fabrication that nothing downstream can distinguish from evidence.
        let child_provider: Arc<dyn Provider> =
            Arc::new(Scripted(Mutex::new(vec!["prose, not an action"])));
        let delegate = delegate_over(
            child_provider,
            Bounds {
                max_repairs: 0,
                ..Bounds::default()
            },
        );
        let registry = ToolRegistry::new().register(delegate);

        let evidence = registry
            .dispatch(
                "triage_specialist",
                &json!({"briefing": "check host X"}),
                &Caller::new("parent-run"),
            )
            .await
            .expect("an exhausted child is evidence, not a dispatch failure");
        assert_eq!(
            evidence,
            json!({ "stopped": StopReason::RepairsExhausted.to_string() })
        );
        assert!(
            evidence.get("verdict").is_none(),
            "an exhausted child must carry no verdict: {evidence}"
        );
    }

    #[tokio::test]
    async fn a_child_whose_provider_dies_surfaces_the_failure_as_evidence() {
        // The subordinate's transport failed on its first call. The parent keeps its turn
        //, a dead child is reduced evidence, not a dead investigation, and the evidence
        // says what actually went wrong instead of a bland placeholder.
        let child_provider: Arc<dyn Provider> = Arc::new(Scripted(Mutex::new(Vec::new())));
        let delegate = delegate_over(child_provider, Bounds::default());
        let registry = ToolRegistry::new().register(delegate);

        let evidence = registry
            .dispatch("triage_specialist", &json!({}), &Caller::new("parent-run"))
            .await
            .expect("a failed child is evidence, not a dispatch failure");
        let error = evidence["error"].as_str().expect("an error string");
        assert!(error.contains("script exhausted"), "{error}");
        assert!(evidence.get("verdict").is_none());
    }

    #[tokio::test]
    async fn a_runaway_child_is_bounded_by_the_delegation_timeout() {
        // A child is a whole reasoning loop, so a subordinate that never returns would
        // otherwise hold the parent's turn open indefinitely. The per-delegation timeout is
        // the bound that makes a hung child a bounded, model-facing failure.
        struct Hangs;
        #[async_trait]
        impl Provider for Hangs {
            async fn chat(
                &self,
                _params: &ChatParams,
                _messages: &[Message],
            ) -> Result<ChatReply, ProviderError> {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(ChatReply::new(r#"{"action":"conclude","verdict":"good"}"#))
            }
        }

        // The default is generous but finite; the override is what a consumer tightens.
        assert_eq!(
            delegate_over(Arc::new(Hangs), Bounds::default()).timeout(),
            Duration::from_secs(300)
        );
        let delegate = delegate_over(Arc::new(Hangs), Bounds::default())
            .with_timeout(Duration::from_millis(50));
        assert_eq!(delegate.timeout(), Duration::from_millis(50));

        // The Debug view names the delegate and its bound without dumping the child's
        // provider, registry or transcript.
        let rendered = format!("{delegate:?}");
        assert!(rendered.contains("triage_specialist"), "{rendered}");
        assert!(rendered.contains("50ms"), "{rendered}");
        assert!(!rendered.contains("subordinate analysis"), "{rendered}");

        let registry = ToolRegistry::new().register(delegate);
        // The catalog line is how the PARENT model learns the subordinate exists at all.
        assert_eq!(
            registry.catalog(),
            "- triage_specialist {\"briefing\": \"<text>\"} → a subordinate analysis verdict"
        );

        let error = registry
            .dispatch("triage_specialist", &json!({}), &Caller::new("parent-run"))
            .await
            .expect_err("a child that never returns must not hold the parent's turn");
        assert!(error.0.contains("timed out"), "{}", error.0);
        // The timeout is typed, so a consumer can route on it without grepping the message.
        assert!(matches!(error.kind(), crate::tool::ToolDenial::TimedOut(_)));
    }
}
