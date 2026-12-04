//! Human-in-the-loop, at both layers it happens.
//!
//! **Act 1, the graph.** A workflow that pauses before an effectful step, hands you a
//! serializable checkpoint, and resumes with the human's decision folded into the state.
//! This is the graph's `interrupt_before` primitive; the nodes are deterministic closures.
//!
//! **Act 2, the agentic loop.** The other half, and the one people assume is missing: a
//! MODEL asks to call an effectful tool and a gate suspends the run before it executes.
//! `AgenticBuilder::ask_gated` is the same production loop, model calls, bounds, fencing,
//! step records, with one question added before each dispatch. The suspended tool has NOT
//! run, the session is parked on it, and a checkpoint resumes to exactly that turn.
//!
//! Run it: `cargo run --features "client" --example hitl_approval`
//!
//! **Full explanation: `examples/hitl_approval/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Change {
    plan: String,
    approved: bool,
    applied: bool,
}

enum Ev {
    Planned(String),
    Approved,
    Applied,
}

impl GraphState for Change {
    type Update = Ev;
    fn apply(&mut self, ev: Ev) {
        match ev {
            Ev::Planned(plan) => self.plan = plan,
            Ev::Approved => self.approved = true,
            Ev::Applied => self.applied = true,
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let plan = FnNode::new("plan", |_s: Change| async {
        Ok::<_, NodeError>(Ev::Planned(
            "scale the web tier from 3 to 10 replicas".into(),
        ))
    });
    // `apply` is the effectful step, it only runs once a human has approved.
    let apply = FnNode::new("apply", |s: Change| async move {
        if s.approved {
            Ok::<_, NodeError>(Ev::Applied)
        } else {
            Err(NodeError::msg("refused: reached apply without approval"))
        }
    });

    let graph = Graph::builder()
        .node(plan)
        .node(apply)
        .entry("plan")
        .edge("plan", "apply")
        .edge("apply", END)
        .interrupt_before("apply") // ← pause for a human before the effectful node
        .build()
        .expect("valid graph");

    let mut session = GraphSession::new(
        &graph,
        GraphBounds::default(),
        Change {
            plan: String::new(),
            approved: false,
            applied: false,
        },
    );

    match GraphRunner::new().run(&mut session).await {
        GraphOutcome::Interrupted { nodes, checkpoint } => {
            println!("PAUSED before {nodes:?} for human review.");
            println!("proposed change: {}", checkpoint.state.plan);

            // The checkpoint is plain serde data, persist it, get a decision out of band,
            // resume in another process/day. Here we approve inline.
            let json = serde_json::to_string(&checkpoint).unwrap();
            let restored: GraphCheckpoint<Change> = serde_json::from_str(&json).unwrap();
            println!("human approves.");

            let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
            resumed
                .resume_from_interrupt(Some(Ev::Approved))
                .expect("resume");
            match GraphRunner::new().run(&mut resumed).await {
                GraphOutcome::Finished { state } => {
                    println!("applied = {}", state.applied);
                }
                other => println!("unexpected: {other:?}"),
            }
        }
        other => println!("expected an interrupt, got {other:?}"),
    }

    agentic_gate().await;
}

/// Act 2: the same approval, but inside an agentic loop where the MODEL asks for the tool.
async fn agentic_gate() {
    use polarstrike_agentic::provider::provider_async_trait;
    use polarstrike_agentic::session::SessionCheckpoint;
    use polarstrike_agentic::tool::tool_async_trait;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Asks for the refund, then concludes once it sees the result.
    struct Model;

    #[provider_async_trait]
    impl Provider for Model {
        async fn chat(
            &self,
            _params: &ChatParams,
            messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            let done = messages.iter().any(|m| m.content.contains("issued"));
            let reply = if done {
                r#"{"action":"conclude","answer":"refund issued"}"#
            } else {
                r#"{"action":"tool","tool":"issue_refund","input":{"amount":500}}"#
            };
            Ok(ChatReply::new(reply.to_string()).with_usage(1, 1))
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
        async fn invoke(&self, _i: &Value, _c: &ToolContext<'_>) -> Result<Value, ToolError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "status": "issued" }))
        }
    }

    let issued = Arc::new(AtomicUsize::new(0));
    let provider = Model;
    let caller = Caller::new("support-42");
    let recorder = InMemoryRecorder::new();

    // ONE definition of the agent, called by both halves. `allow_effectful` is gate 2:
    // effects are default-denied, so this is a decision the consumer writes down rather than
    // a default nobody chose.
    let agent = |issued: Arc<AtomicUsize>| {
        AgenticBuilder::text(
            &provider,
            ChatParams::new("scripted"),
            RunContext::new(&caller, &recorder),
        )
        .registry(
            ToolRegistry::new()
                .allow_effectful()
                .register(IssueRefund(issued)),
        )
    };

    let suspended = agent(issued.clone())
        .ask_gated("refund my order", &mut |tool, _input| match tool {
            "issue_refund" => ToolGate::Suspend,
            _ => ToolGate::Execute,
        })
        .await;

    let GatedBuilderRun::Suspended {
        tool,
        input,
        session,
        ..
    } = suspended
    else {
        println!("expected a suspension, got {suspended:?}");
        return;
    };
    println!(
        "
-- act 2: the agentic loop --"
    );
    println!("SUSPENDED before `{tool}` with {input}");
    println!(
        "effects so far: {} (nothing has run)",
        issued.load(Ordering::SeqCst)
    );

    // Park it. Same serde story as the graph checkpoint above -- and this is the boundary
    // that matters: after this line, nothing from the first half survives except bytes.
    let json = serde_json::to_string(&session.checkpoint()).unwrap();
    let restored: SessionCheckpoint = serde_json::from_str(&json).unwrap();
    println!("human approves.");

    match agent(issued.clone()).resume(restored).await {
        RunOutcome::Finished { output, .. } => {
            println!("conclusion: {output}");
            println!("effects after approval: {}", issued.load(Ordering::SeqCst));
        }
        other => println!("unexpected: {other:?}"),
    }
}
