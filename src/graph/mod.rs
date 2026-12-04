//! The workflow graph: a stateful, typed orchestration layer over the sans-IO kernel.
//!
//! An [`AgenticSession`](crate::session::AgenticSession) runs *one* session to a conclusion.
//! Real systems are often a *workflow* of steps, retrieve, then reason, then critique,
//! then branch on the verdict, maybe loop, maybe pause for a human. That is what this
//! module adds, and it is deliberately shaped like the graph model people already know from
//! LangGraph, **without giving up any of the kernel's guarantees.**
//!
//! # The model
//!
//! - **[`GraphState`]**, a typed struct shared across the whole run (the "blackboard").
//!   Nodes never mutate it directly; they return a `Update`, and the graph folds it in via
//!   your reducer ([`GraphState::apply`]). That is what makes parallel branches merge
//!   *deterministically* instead of racing on last-writer-wins.
//! - **[`Node`]**, one async unit of work over the state. A closure ([`FnNode`]), a whole
//!   agentic run ([`node::AgenticNode`]), or a nested graph ([`node::SubgraphNode`]),
//!   optionally wrapped with a visible failure policy ([`node::RetryNode`] retries,
//!   [`node::FallbackNode`] falls through), so one transient body failure does not kill a
//!   whole checkpointed run.
//! - **Edges**, control flow: a static edge, a fan-out to several nodes, or a
//!   *conditional* router that picks the next node(s) from the current state.
//! - **Super-steps**, execution is bulk-synchronous: the current *frontier* of nodes runs
//!   (concurrently on fan-out), their updates fold into the state in a deterministic order,
//!   and the next frontier is computed. Two edges into the same node **join** there, a
//!   shared successor waits for its static predecessors, so fan-in is correct even when the
//!   converging paths differ in length. (A join fed by *conditional* edges can't be barriered
//!   statically; synchronize those with equal-length paths or a subgraph.)
//!
//! # What carries over from the kernel
//!
//! - **Bounded by construction.** [`GraphBounds`] caps super-steps, per-node visits (the
//!   cycle bound), fan-out width, and wall clock, and every node body runs under its own
//!   [`Node::timeout`] ceiling, so a body that stops making progress fails the run
//!   honestly instead of outliving every cap. A runaway graph is an honest
//!   [`GraphStopReason`], never an infinite loop.
//! - **Audit-first, once a sink is attached.** Every node transition emits a
//!   [`NodeRecord`], and a [`GraphRunner`] built with [`GraphRunner::with_recorder`]
//!   persists each one before the next node runs; a failed write fails the run (except on
//!   the path that is already failing on a node error, where the write's error is dropped
//!   rather than masking the cause). This is a kernel guarantee that does **not** carry over
//!   whole: unlike a single run, whose `RunContext` makes the recorder a required
//!   constructor argument, [`GraphRunner::new`] and its `default()` attach none. An
//!   unaudited run is a supported mode, its records stay in the session and ride into
//!   [`GraphCheckpoint::pending_records`], but nothing durable is written and no
//!   `DiscardRecorder` appears in the diff to say so.
//! - **Reviewable shape.** [`Graph::topology`], [`Graph::to_dot`] and
//!   [`Graph::to_mermaid`] export the wiring, conditional edges shown honestly with no
//!   fabricated targets, approval gates included, so a reviewer approves the actual
//!   shape even when a preset or a subgraph wired it.
//! - **Checkpointable & resumable.** [`GraphCheckpoint`] is plain serde data (state +
//!   position), so a graph pauses and resumes, including at a first-class
//!   human-in-the-loop interrupt.
//! - **Sans-IO core.** [`GraphSession`] decides *what* runs next and does no IO; the runner
//!   does the IO. Same inversion, same testability.
//!
//! Worked examples ship with the crate: `examples/reflection_graph/main.rs` (a cycle with a
//! conditional edge), `examples/supervisor/main.rs` (routing to worker nodes) and
//! `examples/hitl_approval/main.rs` (interrupt, checkpoint, resume), and the prose walkthrough is
//! the [workflows chapter](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/blob/main/docs/workflows.md).

mod build;
pub mod node;
pub mod presets;
mod runner;
mod session;

/// The `async_trait` attribute macro, re-exported beside the graph's two consumer-implemented
/// traits, [`Node`] and [`GraphRecorder`], so either can be written with
/// `#[polarstrike_agentic::graph::graph_async_trait]` and no direct `async-trait`
/// dependency; the same convention as [`tool_async_trait`](crate::tool::tool_async_trait).
pub use async_trait::async_trait as graph_async_trait;

pub use build::{Branch, END, EdgeShape, Graph, GraphBuildError, GraphBuilder};
pub use node::{
    AgenticNode, FallbackNode, FnNode, Node, NodeContext, NodeError, RetryNode, SubgraphNode,
};
pub use runner::{
    GraphError, GraphEvent, GraphOutcome, GraphRecorder, GraphRecorderError, GraphRunner,
    InMemoryGraphRecorder,
};
pub use session::{
    GraphBounds, GraphCheckpoint, GraphSession, GraphSessionError, GraphStopReason, GraphTurn,
    NodeOutcome, NodeRecord, NodeRecordKind,
};

/// Typed shared state threaded through a graph, the "blackboard" every node reads.
///
/// Nodes do not mutate the state directly; each returns an [`Update`](GraphState::Update),
/// and the graph folds it in with your reducer [`apply`](GraphState::apply). Updates from a
/// fan-out are applied in a deterministic order (the frontier order), so a graph run is
/// reproducible and its audit trail is meaningful.
///
/// ```
/// # use polarstrike_agentic::graph::GraphState;
/// #[derive(Clone)]
/// struct Draft { text: String, revisions: u32 }
///
/// enum Edit { Replace(String), Bump }
///
/// impl GraphState for Draft {
///     type Update = Edit;
///     fn apply(&mut self, update: Edit) {
///         match update {
///             Edit::Replace(t) => self.text = t,
///             Edit::Bump => self.revisions += 1,
///         }
///     }
/// }
/// ```
pub trait GraphState: Clone + Send + Sync + 'static {
    /// The delta a node produces; the reducer folds it into the state.
    type Update: Send + 'static;

    /// Fold one update into the state (the reducer). Called once per node result, in
    /// frontier order, so fan-in is deterministic.
    fn apply(&mut self, update: Self::Update);
}
