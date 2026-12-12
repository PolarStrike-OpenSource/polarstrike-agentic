//! Workflows: several steps that share one state.
//!
//! A step reads the [`GraphState`] and returns an update. Your [`GraphState::apply`] adds the
//! update to the state, so steps that run at the same time never overwrite each other by
//! accident. Connections decide what comes next: always the same step, several at once, or a
//! choice that depends on the state.
//!
//! Build a workflow with [`Graph::builder`] and run it with a [`GraphRunner`]. It can loop, wait
//! for a person, be stored and continue later. [`GraphBounds`] end it if it never finishes by
//! itself.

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

/// The state that all steps of a workflow share. It is your own type.
///
/// Updates are applied one after another in a fixed order, even if their steps ran at the same
/// time. The same inputs therefore give the same result.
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
    /// What a step returns. An enum with one variant for each kind of change works well.
    type Update: Send + 'static;

    /// Adds an update to the state.
    fn apply(&mut self, update: Self::Update);
}
