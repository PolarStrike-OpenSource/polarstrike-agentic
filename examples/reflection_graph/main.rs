//! A reflection workflow on the graph runtime: a *maker* drafts, a *critic* critiques, and the
//! graph loops back to the maker until the critic approves, a cycle, a conditional edge, and
//! typed shared state, wired by the `reflection` preset. Streams its progress events. The nodes
//! are deterministic closures; swap them for `AgenticNode`s and it is two LLM sessions in a
//! critique loop.
//!
//! Run it: `cargo run --features "client" --example reflection_graph`
//!
//! **Full explanation: `examples/reflection_graph/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use polarstrike_agentic::graph::presets;
use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Essay {
    text: String,
    revisions: u32,
    approved: bool,
}

enum Edit {
    Draft(String),
    Review { approved: bool },
}

impl GraphState for Essay {
    type Update = Edit;
    fn apply(&mut self, edit: Edit) {
        match edit {
            Edit::Draft(text) => {
                self.text = text;
                self.revisions += 1;
            }
            Edit::Review { approved } => self.approved = approved,
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // The maker adds a sentence each round; the critic approves once there are two.
    let make = FnNode::new("make", |s: Essay| async move {
        let next = s.text.matches('.').count() + 1;
        let text = format!("{} Sentence {next}.", s.text);
        Ok::<_, NodeError>(Edit::Draft(text.trim().to_string()))
    });
    let critique = FnNode::new("critique", |s: Essay| async move {
        let sentences = s.text.matches('.').count();
        Ok::<_, NodeError>(Edit::Review {
            approved: sentences >= 2,
        })
    });

    let graph = presets::reflection(make, critique, |s: &Essay| s.approved)
        .expect("valid reflection graph");

    let mut session = GraphSession::new(
        &graph,
        GraphBounds::default(),
        Essay {
            text: String::new(),
            revisions: 0,
            approved: false,
        },
    );

    println!("--- workflow events ---");
    let outcome = GraphRunner::new()
        .run_streamed(&mut session, &mut |event| println!("{event:?}"))
        .await;

    match outcome {
        GraphOutcome::Finished { state } => {
            println!(
                "\napproved after {} revision(s):\n{}",
                state.revisions, state.text
            );
        }
        GraphOutcome::Stopped { reason, .. } => println!("\nstopped: {reason}"),
        other => println!("\n{other:?}"),
    }
}
