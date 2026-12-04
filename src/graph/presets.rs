//! Prebuilt graph shapes for the common multi-step patterns, so you don't re-wire them by
//! hand. Each returns a validated [`Graph`] you drive with a [`GraphRunner`](super::GraphRunner).
//!
//! - [`reflection`], a maker/critic loop (draft → critique → revise until approved).
//! - [`supervisor`], a supervisor that routes to worker nodes until it decides it is done.
//!
//! A **ReAct** loop (reason → act → observe → repeat) is just a single
//! [`AgenticNode`](super::AgenticNode) with tools, or, without a graph at all, an
//! [`AgenticBuilder`](crate::agentic_runner::AgenticBuilder); no preset is needed. **Plan-and-execute** is
//! a [`supervisor`] whose supervisor node writes a plan into the state and whose `route`
//! walks it.

use std::sync::Arc;

use super::node::Node;
use super::{END, Graph, GraphBuildError, GraphState};

/// A reflection loop: `maker` produces a draft, `critic` critiques it, and the graph loops
/// back to `maker` until `approved` reads true (or a [`GraphBounds`](super::GraphBounds)
/// backstop stops it). The node names come from the nodes themselves; `maker` is the entry.
///
/// ```
/// # use polarstrike_agentic::graph::{FnNode, GraphState, NodeError, presets};
/// # #[derive(Clone, serde::Serialize, serde::Deserialize)]
/// # struct D { v: u32, ok: bool }
/// # enum E { Made, Judged(bool) }
/// # impl GraphState for D { type Update = E; fn apply(&mut self, u: E) { match u { E::Made => self.v += 1, E::Judged(b) => self.ok = b } } }
/// let make = FnNode::new("make", |_s: D| async { Ok::<_, NodeError>(E::Made) });
/// let critique = FnNode::new("critique", |s: D| async move { Ok::<_, NodeError>(E::Judged(s.v >= 2)) });
/// let graph = presets::reflection(make, critique, |s: &D| s.ok).unwrap();
/// ```
///
/// # Errors
///
/// A [`GraphBuildError`] if the two nodes collide or the graph is otherwise invalid.
pub fn reflection<S, M, C>(
    maker: M,
    critic: C,
    approved: impl Fn(&S) -> bool + Send + Sync + 'static,
) -> Result<Graph<S>, GraphBuildError>
where
    S: GraphState,
    M: Node<S> + 'static,
    C: Node<S> + 'static,
{
    let maker_name = maker.name().to_string();
    let critic_name = critic.name().to_string();
    if maker_name == critic_name {
        return Err(GraphBuildError::NameCollision(maker_name));
    }
    let loop_target = maker_name.clone();
    Graph::builder()
        .node(maker)
        .node(critic)
        .entry(maker_name.clone())
        .edge(maker_name, critic_name.clone())
        .conditional(critic_name, move |state: &S| {
            if approved(state) {
                vec![END.to_string()]
            } else {
                vec![loop_target.clone()]
            }
        })
        .build()
}

/// A supervisor pattern: the `supervisor` node runs, then `route` picks the next worker (by
/// name) from the state, or `None` to finish. Each worker loops back to the supervisor, so
/// the supervisor stays in control until it is done. Cycles are bounded by
/// [`GraphBounds`](super::GraphBounds).
///
/// `route` reads whatever decision the supervisor node wrote into the state; returning
/// [`END`] or `None` ends the run.
///
/// # Errors
///
/// A [`GraphBuildError`] if names collide, a worker is unnamed-duplicate, or the graph is
/// otherwise invalid.
pub fn supervisor<S>(
    supervisor: impl Node<S> + 'static,
    workers: impl IntoIterator<Item = Arc<dyn Node<S>>>,
    route: impl Fn(&S) -> Option<String> + Send + Sync + 'static,
) -> Result<Graph<S>, GraphBuildError>
where
    S: GraphState,
{
    let supervisor_name = supervisor.name().to_string();
    // Detect name collisions up front (a duplicate worker, or a worker that shadows the
    // supervisor, would silently replace a node / overwrite an edge and quietly mis-wire).
    let workers: Vec<Arc<dyn Node<S>>> = workers.into_iter().collect();
    let mut seen = std::collections::BTreeSet::new();
    for worker in &workers {
        let name = worker.name().to_string();
        if name == supervisor_name || !seen.insert(name.clone()) {
            return Err(GraphBuildError::NameCollision(name));
        }
    }
    let mut builder = Graph::builder()
        .node(supervisor)
        .entry(supervisor_name.clone())
        .conditional(supervisor_name.clone(), move |state: &S| {
            match route(state) {
                Some(worker) if worker != END => vec![worker],
                _ => vec![END.to_string()],
            }
        });
    for worker in workers {
        let worker_name = worker.name().to_string();
        builder = builder
            .add_node(worker)
            .edge(worker_name, supervisor_name.clone());
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::node::{FnNode, NodeError};
    use crate::graph::{GraphBounds, GraphOutcome, GraphRunner, GraphSession};
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Serialize, Deserialize)]
    struct Draft {
        version: u32,
        approved: bool,
    }
    enum DraftEdit {
        Made,
        Judged(bool),
    }
    impl GraphState for Draft {
        type Update = DraftEdit;
        fn apply(&mut self, edit: DraftEdit) {
            match edit {
                DraftEdit::Made => self.version += 1,
                DraftEdit::Judged(ok) => self.approved = ok,
            }
        }
    }

    #[tokio::test]
    async fn reflection_loops_until_approved() {
        let make = FnNode::new("make", |_s: Draft| async {
            Ok::<_, NodeError>(DraftEdit::Made)
        });
        // Approves once the draft has been revised at least twice.
        let critique = FnNode::new("critique", |s: Draft| async move {
            Ok::<_, NodeError>(DraftEdit::Judged(s.version >= 2))
        });
        let graph = reflection(make, critique, |s: &Draft| s.approved).unwrap();
        let mut session = GraphSession::new(
            &graph,
            GraphBounds::default(),
            Draft {
                version: 0,
                approved: false,
            },
        );
        match GraphRunner::new().run(&mut session).await {
            GraphOutcome::Finished { state } => {
                assert_eq!(state.version, 2);
                assert!(state.approved);
            }
            other => panic!("expected Finished, got {other:?}"),
        }
    }

    #[derive(Clone, Serialize, Deserialize)]
    struct Work {
        done: Vec<String>,
        step: u32,
    }
    enum WorkEdit {
        Planned,
        Did(String),
    }
    impl GraphState for Work {
        type Update = WorkEdit;
        fn apply(&mut self, edit: WorkEdit) {
            match edit {
                WorkEdit::Planned => self.step += 1,
                WorkEdit::Did(name) => self.done.push(name),
            }
        }
    }

    #[tokio::test]
    async fn supervisor_routes_to_each_worker_then_finishes() {
        let boss = FnNode::new("boss", |_s: Work| async {
            Ok::<_, NodeError>(WorkEdit::Planned)
        });
        let alpha: Arc<dyn Node<Work>> = Arc::new(FnNode::new("alpha", |_s: Work| async {
            Ok::<_, NodeError>(WorkEdit::Did("alpha".into()))
        }));
        let beta: Arc<dyn Node<Work>> = Arc::new(FnNode::new("beta", |_s: Work| async {
            Ok::<_, NodeError>(WorkEdit::Did("beta".into()))
        }));
        let graph = supervisor(boss, vec![alpha, beta], |s: &Work| match s.step {
            1 => Some("alpha".to_string()),
            2 => Some("beta".to_string()),
            _ => None,
        })
        .unwrap();
        let mut session = GraphSession::new(
            &graph,
            GraphBounds::default(),
            Work {
                done: Vec::new(),
                step: 0,
            },
        );
        match GraphRunner::new().run(&mut session).await {
            GraphOutcome::Finished { state } => {
                assert_eq!(state.done, vec!["alpha", "beta"]);
                assert_eq!(state.step, 3);
            }
            other => panic!("expected Finished, got {other:?}"),
        }
    }

    // ---- a preset refuses to wire a graph whose names collide --------------------------

    #[test]
    fn reflection_refuses_a_maker_and_critic_that_share_a_name() {
        // Registering both under one name would silently REPLACE the maker with the critic
        // and compile a one-node self-loop that critiques nothing, a graph that looks
        // right, builds clean, and never revises. Refuse it instead.
        let make = FnNode::new("step", |_s: Draft| async {
            Ok::<_, NodeError>(DraftEdit::Made)
        });
        let critique = FnNode::new("step", |_s: Draft| async {
            Ok::<_, NodeError>(DraftEdit::Judged(true))
        });
        match reflection(make, critique, |s: &Draft| s.approved) {
            Err(GraphBuildError::NameCollision(name)) => assert_eq!(name, "step"),
            Err(other) => panic!("expected NameCollision, got {other:?}"),
            Ok(_) => panic!("a maker and critic sharing a name must not compile into a graph"),
        }
    }

    #[test]
    fn supervisor_refuses_a_worker_that_shadows_the_supervisor() {
        // A worker named like the supervisor would overwrite the supervisor's conditional
        // edge with a plain loop-back: the supervisor would stop being in control of the
        // run while the graph still built and ran.
        let boss = FnNode::new("boss", |_s: Work| async {
            Ok::<_, NodeError>(WorkEdit::Planned)
        });
        let shadow: Arc<dyn Node<Work>> = Arc::new(FnNode::new("boss", |_s: Work| async {
            Ok::<_, NodeError>(WorkEdit::Did("shadow".into()))
        }));
        match supervisor(boss, vec![shadow], |_s: &Work| None::<String>) {
            Err(GraphBuildError::NameCollision(name)) => assert_eq!(name, "boss"),
            Err(other) => panic!("expected NameCollision, got {other:?}"),
            Ok(_) => panic!("a worker that shadows the supervisor must be refused"),
        }
    }

    #[test]
    fn supervisor_refuses_two_workers_sharing_a_name() {
        // The second registration would silently replace the first, so the supervisor would
        // route to a name that runs the wrong body.
        let boss = FnNode::new("boss", |_s: Work| async {
            Ok::<_, NodeError>(WorkEdit::Planned)
        });
        let first: Arc<dyn Node<Work>> = Arc::new(FnNode::new("worker", |_s: Work| async {
            Ok::<_, NodeError>(WorkEdit::Did("first".into()))
        }));
        let second: Arc<dyn Node<Work>> = Arc::new(FnNode::new("worker", |_s: Work| async {
            Ok::<_, NodeError>(WorkEdit::Did("second".into()))
        }));
        match supervisor(boss, vec![first, second], |_s: &Work| None::<String>) {
            Err(GraphBuildError::NameCollision(name)) => assert_eq!(name, "worker"),
            Err(other) => panic!("expected NameCollision, got {other:?}"),
            Ok(_) => panic!("two workers sharing a name must be refused"),
        }
        assert_eq!(
            GraphBuildError::NameCollision("worker".into()).to_string(),
            "colliding node name `worker`"
        );
    }
}
