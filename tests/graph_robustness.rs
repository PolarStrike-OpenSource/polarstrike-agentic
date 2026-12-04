//! Graph-runtime robustness: adversarial and degenerate graphs must fail or stop *honestly*
//!, never hang, never panic, never fabricate a result.

#![cfg(feature = "client")] // client-only surface; kernel builds skip this file

use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct S {
    hits: u32,
}

impl GraphState for S {
    type Update = ();
    fn apply(&mut self, _update: ()) {
        self.hits += 1;
    }
}

fn node(name: &'static str) -> impl Node<S> {
    FnNode::new(name, |_s: S| async { Ok::<_, NodeError>(()) })
}

#[tokio::test]
async fn a_conditional_route_to_an_unknown_node_fails_honestly() {
    let graph = Graph::builder()
        .node(node("start"))
        .entry("start")
        .conditional("start", |_s: &S| vec!["ghost".to_string()]) // routes to a node that does not exist
        .build()
        .unwrap();
    let mut session = GraphSession::new(&graph, GraphBounds::default(), S { hits: 0 });
    let outcome = GraphRunner::new().run(&mut session).await;
    assert!(matches!(
        outcome,
        GraphOutcome::Failed {
            error: GraphError::UnknownNode(_),
            ..
        }
    ));
}

#[tokio::test]
async fn a_fan_out_beyond_the_width_cap_stops_honestly() {
    let graph = Graph::builder()
        .node(node("start"))
        .node(node("a"))
        .node(node("b"))
        .node(node("c"))
        .entry("start")
        .fan_out("start", ["a", "b", "c"])
        .edge("a", END)
        .edge("b", END)
        .edge("c", END)
        .build()
        .unwrap();
    let bounds = GraphBounds {
        max_frontier: 2,
        ..GraphBounds::default()
    };
    let mut session = GraphSession::new(&graph, bounds, S { hits: 0 });
    let outcome = GraphRunner::new().run(&mut session).await;
    assert!(matches!(
        outcome,
        GraphOutcome::Stopped {
            reason: GraphStopReason::FrontierTooWide,
            ..
        }
    ));
}

#[tokio::test]
async fn a_self_looping_graph_stops_on_the_super_step_budget() {
    let graph = Graph::builder()
        .node(node("loop"))
        .entry("loop")
        .edge("loop", "loop")
        .build()
        .unwrap();
    let bounds = GraphBounds {
        max_super_steps: 3,
        max_node_visits: 1_000, // let the super-step budget be the one that fires
        ..GraphBounds::default()
    };
    let mut session = GraphSession::new(&graph, bounds, S { hits: 0 });
    let outcome = GraphRunner::new().run(&mut session).await;
    assert!(matches!(
        outcome,
        GraphOutcome::Stopped {
            reason: GraphStopReason::SuperStepsExhausted,
            ..
        }
    ));
}

#[tokio::test]
async fn a_zero_super_step_budget_refuses_deterministically() {
    let graph = Graph::builder()
        .node(node("only"))
        .entry("only")
        .edge("only", END)
        .build()
        .unwrap();
    let bounds = GraphBounds {
        max_super_steps: 0,
        ..GraphBounds::default()
    };
    let mut session = GraphSession::new(&graph, bounds, S { hits: 0 });
    let outcome = GraphRunner::new().run(&mut session).await;
    assert!(matches!(outcome, GraphOutcome::Stopped { .. }));
    // Nothing ran.
    if let GraphOutcome::Stopped { state, .. } = outcome {
        assert_eq!(state.hits, 0);
    }
}
