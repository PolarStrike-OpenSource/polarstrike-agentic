//! Getting a workflow approved BEFORE it is allowed to run: export the exact wiring a reviewer
//! signs off on, Mermaid, Graphviz DOT, the topology and the approval gates, then run the
//! reviewed graph and watch it pause at exactly the gate the diagram drew.
//!
//! Run it: `cargo run --features "client" --example workflow_review`
//!
//! **Full explanation: `examples/workflow_review/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::{Arc, Mutex};

use polarstrike_agentic::graph::EdgeShape;
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::ProviderError;
use serde::{Deserialize, Serialize};

/// What triage decided, a CLOSED set. The model answers in free text; that text is mapped
/// onto one of these before anything routes on it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Verdict {
    /// Restart the unhealthy service, the branch with a side effect.
    RestartService,
    /// File a note and stop, the branch that touches nothing.
    LogOnly,
}

impl Verdict {
    /// Map a model reply onto the closed set. Anything unrecognised lands on `LogOnly`, the
    /// branch with no side effect, so an unexpected answer cannot reach the effectful path.
    fn from_reply(reply: &str) -> Self {
        match reply.trim().to_ascii_lowercase().as_str() {
            "restart" => Self::RestartService,
            _ => Self::LogOnly,
        }
    }
}

/// The blackboard the runbook shares.
#[derive(Clone, Serialize, Deserialize)]
struct Incident {
    /// The paging alert that started this run.
    alert: String,
    /// What triage concluded (the conditional edge reads this).
    verdict: Verdict,
    /// Whether the effectful step actually ran.
    restarted: bool,
    /// What the no-op branch filed.
    note: String,
}

/// What a node posts back; the reducer folds it in.
enum Step {
    /// Triage reached a verdict.
    Triaged(Verdict),
    /// The service was restarted.
    Restarted,
    /// A ticket was filed instead.
    Noted(String),
}

impl GraphState for Incident {
    type Update = Step;
    fn apply(&mut self, step: Step) {
        match step {
            Step::Triaged(verdict) => self.verdict = verdict,
            Step::Restarted => self.restarted = true,
            Step::Noted(note) => self.note = note,
        }
    }
}

/// A fresh incident, starting from the safe verdict: nothing is decided yet, and the value
/// a run starts from must not be the branch that acts.
fn incident(alert: &str) -> Incident {
    Incident {
        alert: alert.to_string(),
        verdict: Verdict::LogOnly,
        restarted: false,
        note: String::new(),
    }
}

/// A "model": scripted replies, so the example runs with zero network. Swap it for
/// `OpenAiCompat`/`AnthropicNative` and the wiring below is unchanged.
struct Scripted(Mutex<Vec<&'static str>>);

#[polarstrike_agentic::tool::tool_async_trait]
impl Provider for Scripted {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut replies = self
            .0
            .lock()
            .expect("the scripted reply list was poisoned by a panicking caller");
        if replies.is_empty() {
            return Err(ProviderError::Transport("script exhausted".into()));
        }
        Ok(ChatReply::new(replies.remove(0).to_string()).with_usage(12, 4))
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // Triage is a full agentic session as one node: bounds, fencing and a schema-validated
    // conclusion still hold. Its answer is untrusted text, so `map` folds it through the
    // closed set above.
    let triage = AgenticNode::new(
        "triage",
        Arc::new(Scripted(Mutex::new(vec![
            r#"{"action":"conclude","answer":"restart"}"#,
            r#"{"action":"conclude","answer":"log"}"#,
        ]))),
        ChatParams::new("scripted"),
        TextAnswer::new(),
        |s: &Incident| format!("Alert: {}\nAnswer with one word: restart or log.", s.alert),
        |outcome, _s: &Incident| match outcome {
            RunOutcome::Finished { output, .. } => Step::Triaged(Verdict::from_reply(&output)),
            // An exhausted budget or a transport failure is NOT a verdict. Folding both to
            // `LogOnly` keeps the effectful branch unreachable without a real answer.
            RunOutcome::Stopped { .. } | RunOutcome::Failed { .. } => {
                Step::Triaged(Verdict::LogOnly)
            }
        },
    )
    .instructions_text("You triage alerts for a payments service. One word only.");

    let restart_service = FnNode::new("restart_service", |_s: Incident| async {
        println!("       (restart_service ran. This is the step the gate protects)");
        Ok::<_, NodeError>(Step::Restarted)
    });
    let log_only = FnNode::new("log_only", |_s: Incident| async {
        Ok::<_, NodeError>(Step::Noted("filed a low-priority ticket".into()))
    });

    let graph = Graph::builder()
        .node(triage)
        .node(restart_service)
        .node(log_only)
        .entry("triage")
        // The one conditional edge. Its target is a function of state, so which way it goes
        // is not knowable before a run, which is exactly what the export below refuses to
        // fake.
        .conditional("triage", |s: &Incident| match s.verdict {
            Verdict::RestartService => vec!["restart_service".to_string()],
            Verdict::LogOnly => vec!["log_only".to_string()],
        })
        .edge("restart_service", END)
        .edge("log_only", END)
        // The approval gate: the run pauses BEFORE the effectful node, every time.
        .interrupt_before("restart_service")
        .build()
        .expect("the runbook is wired: an entry, no dangling node, no unknown static target");

    // ---- the review artifact -----------------------------------------------------------
    // Wiring is not always in the reviewer's hand, a preset or a nested subgraph wires its
    // edges inside the framework, so the shape is exported rather than read off the source.
    println!("=== review pack: payments on-call runbook ===");
    println!("entry node    : {}", graph.entry());
    println!(
        "approval gates: {:?}  (the run pauses BEFORE these)",
        graph.interrupt_gates()
    );
    println!("topology      :");
    for (from, shape) in graph.topology() {
        match shape {
            EdgeShape::Static(targets) => println!("  {from:<16} -> {}", targets.join(", ")),
            EdgeShape::Conditional => {
                println!("  {from:<16} -> ?   conditional: target picked from state at run time");
            }
        }
    }
    println!("  ({END} is the reserved end-of-path target)");

    println!("\n--- Mermaid (paste into the pull request; it renders inline) ---");
    print!("{}", graph.to_mermaid());

    println!("\n--- Graphviz DOT (`dot -Tsvg runbook.dot`) ---");
    print!("{}", graph.to_dot());

    println!(
        "\nBoth renders draw `triage` reaching a `?` on a dashed edge, and neither draws a\n\
         direction. The router reads the verdict the triage session produced, so the target is\n\
         a run-time fact, and a diagram that picked one would be a fiction to approve. The\n\
         gate is the hexagon: WHERE a run pauses is fixed at build time, so that one is drawn."
    );

    // ---- the same approved graph, run twice --------------------------------------------
    println!("\n=== run 1: the scripted model answers \"restart\" ===");
    let mut first = GraphSession::new(
        &graph,
        GraphBounds::default(),
        incident("checkout p99 latency 4.2s, error rate 3%"),
    );
    match GraphRunner::new().run(&mut first).await {
        GraphOutcome::Interrupted { nodes, checkpoint } => {
            println!("  PAUSED before {nodes:?}, the hexagon, reached by the dashed edge.");
            println!(
                "  verdict {:?}; restarted so far = {}",
                checkpoint.state.verdict, checkpoint.state.restarted
            );
            println!("  the checkpoint is plain serde data: persist it, collect the");
            println!("  decision, resume, that half is examples/hitl_approval.rs.");
        }
        // An "expected X, got Y" println is not a check: the example prints its surprise and
        // exits 0, so a graph that stopped routing through the gate would still look fine.
        other => panic!("the gate must pause run 1 before the effectful node, got {other:?}"),
    }

    println!("\n=== run 2: the scripted model answers \"log\" ===");
    let mut second = GraphSession::new(
        &graph,
        GraphBounds::default(),
        incident("nightly backup job took 40 minutes"),
    );
    match GraphRunner::new().run(&mut second).await {
        GraphOutcome::Finished { state } => {
            println!(
                "  FINISHED without reaching the gate, verdict {:?}, restarted = {}",
                state.verdict, state.restarted
            );
            println!("  note filed: {}", state.note);
        }
        other => {
            panic!("run 2 must finish on the no-op branch without reaching the gate, got {other:?}")
        }
    }

    println!(
        "\nProven: the exported shape is the shape that ran. The gate paused run 1 before\n\
         `restart_service`, and the single conditional edge landed on a different node in each\n\
         run, so an export that drew a direction would have shown a reviewer something that\n\
         is only true half the time."
    );
}
