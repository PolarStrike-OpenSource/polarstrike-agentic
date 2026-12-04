//! A supervisor multi-session workflow: a supervisor node decides which specialist runs next,
//! each specialist reports back, and the supervisor loops until the work is done, wired by the
//! `supervisor` preset. The nodes are deterministic closures; swap them for `AgenticNode`s and
//! it becomes a real team of LLM sessions.
//!
//! Run it: `cargo run --features "client" --example supervisor`
//!
//! **Full explanation: `examples/supervisor/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Arc;

use polarstrike_agentic::graph::presets;
use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Mission {
    step: u32,
    findings: Vec<String>,
}

enum Progress {
    Assigned,
    Reported(String),
}

impl GraphState for Mission {
    type Update = Progress;
    fn apply(&mut self, update: Progress) {
        match update {
            Progress::Assigned => self.step += 1,
            Progress::Reported(note) => self.findings.push(note),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let supervisor_node = FnNode::new("supervisor", |_s: Mission| async {
        Ok::<_, NodeError>(Progress::Assigned)
    });
    let searcher: Arc<dyn Node<Mission>> = Arc::new(FnNode::new("searcher", |_s: Mission| async {
        Ok::<_, NodeError>(Progress::Reported("found 3 candidate hosts".into()))
    }));
    let writer: Arc<dyn Node<Mission>> = Arc::new(FnNode::new("writer", |_s: Mission| async {
        Ok::<_, NodeError>(Progress::Reported("drafted the incident summary".into()))
    }));

    // The supervisor routes by how many assignments it has made; `None` ends the mission.
    let graph = presets::supervisor(
        supervisor_node,
        vec![searcher, writer],
        |s: &Mission| match s.step {
            1 => Some("searcher".to_string()),
            2 => Some("writer".to_string()),
            _ => None,
        },
    )
    .expect("valid supervisor graph");

    let mut session = GraphSession::new(
        &graph,
        GraphBounds::default(),
        Mission {
            step: 0,
            findings: Vec::new(),
        },
    );

    println!("--- mission events ---");
    let outcome = GraphRunner::new()
        .run_streamed(&mut session, &mut |event| println!("{event:?}"))
        .await;

    match outcome {
        GraphOutcome::Finished { state } => {
            println!("\nmission complete after {} assignment(s):", state.step);
            for finding in &state.findings {
                println!("  - {finding}");
            }
        }
        other => println!("\n{other:?}"),
    }
}
