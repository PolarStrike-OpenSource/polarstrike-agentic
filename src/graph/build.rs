//! Building and validating a graph: nodes, edges, and the entry point.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use thiserror::Error;

use super::GraphState;
use super::node::Node;

/// The reserved target name that ends a path. An edge to `END` (or a conditional router
/// returning it) finishes that branch; when the whole frontier reaches `END`, the graph
/// finishes.
pub const END: &str = "__end__";

/// A conditional-edge router: picks the next node name(s) from the current state.
pub type Router<S> = Box<dyn Fn(&S) -> Vec<String> + Send + Sync>;

/// A node's outgoing control flow.
pub enum Branch<S: GraphState> {
    /// Go to these nodes next. One name = a plain edge; several = a fan-out that runs them
    /// concurrently. `END` among them ends that path.
    To(Vec<String>),
    /// A router that picks the next node(s) from the current state, the conditional edge.
    /// Returning an empty vec is treated as `END` for that path; returning `END` ends it.
    Cond(Router<S>),
}

impl<S: GraphState> std::fmt::Debug for Branch<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::To(targets) => f.debug_tuple("To").field(targets).finish(),
            Self::Cond(_) => f.debug_tuple("Cond").finish_non_exhaustive(),
        }
    }
}

/// The statically knowable shape of one node's outgoing control flow, what
/// [`Graph::topology`] reports. A router's targets depend on state, so
/// [`Conditional`](EdgeShape::Conditional) deliberately lists none: the exported shape
/// never fabricates a decision a run has not made.
///
/// **Deliberately exhaustive**, no `#[non_exhaustive]`. A new kind of edge changes what a
/// reviewer must approve; the compile error in every consumer is the notification wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdgeShape {
    /// Static targets, sorted and deduplicated; may include [`END`].
    Static(Vec<String>),
    /// A conditional router picks the target(s) from the state at run time.
    Conditional,
}

/// Mermaid labels sit inside double quotes; the entity code keeps a quote in a node name
/// from terminating the label and injecting flowchart syntax into a review artifact.
fn mermaid_escape(name: &str) -> String {
    name.replace('"', "#quot;")
}

/// DOT double-quoted strings escape with backslashes; backslash first, so an escaped quote
/// is never re-escaped.
fn dot_escape(name: &str) -> String {
    name.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A compiled, validated workflow graph. Build one with [`Graph::builder`]. The graph is the
/// *code* (nodes + edges); a run's *data* (state + position) lives in the
/// [`GraphSession`](crate::graph::GraphSession) and its checkpoints, so the same graph can
/// drive many concurrent runs.
pub struct Graph<S: GraphState> {
    entry: String,
    nodes: BTreeMap<String, Arc<dyn Node<S>>>,
    branches: BTreeMap<String, Branch<S>>,
    interrupt_before: BTreeSet<String>,
}

impl<S: GraphState> std::fmt::Debug for Graph<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Graph")
            .field("entry", &self.entry)
            .field("nodes", &self.node_names())
            .field("interrupt_before", &self.interrupt_before)
            .finish_non_exhaustive()
    }
}

impl<S: GraphState> Graph<S> {
    /// Start building a graph.
    pub fn builder() -> GraphBuilder<S> {
        GraphBuilder::new()
    }

    /// The entry node name.
    pub fn entry(&self) -> &str {
        &self.entry
    }

    /// The registered node names, sorted.
    pub fn node_names(&self) -> Vec<&str> {
        self.nodes.keys().map(String::as_str).collect()
    }

    /// Every node's outgoing control flow, sorted by node name, the reviewable *shape* of
    /// the graph. Static targets come sorted and deduplicated and may include [`END`]; a
    /// conditional edge reports [`EdgeShape::Conditional`] with no targets, because a
    /// router's decision depends on state and a fabricated one would be a lie. Pair with
    /// [`entry`](Self::entry) and [`interrupt_gates`](Self::interrupt_gates) for the full
    /// pre-run shape; [`to_dot`](Self::to_dot) and [`to_mermaid`](Self::to_mermaid) render
    /// exactly this.
    ///
    /// The export exists because the wiring is not always in the reviewer's hand: presets
    /// and nested subgraphs wire their edges inside the crate, so approving such a
    /// workflow without an export would mean reading framework source.
    pub fn topology(&self) -> Vec<(String, EdgeShape)> {
        self.branches
            .iter()
            .map(|(from, branch)| {
                let shape = match branch {
                    Branch::To(targets) => {
                        let mut targets = targets.clone();
                        targets.sort();
                        targets.dedup();
                        EdgeShape::Static(targets)
                    }
                    Branch::Cond(_) => EdgeShape::Conditional,
                };
                (from.clone(), shape)
            })
            .collect()
    }

    /// The nodes gated by [`interrupt_before`](GraphBuilder::interrupt_before), sorted.
    /// Where a run pauses for a human is part of the shape a reviewer must see, so the
    /// gates are exported beside [`topology`](Self::topology) rather than left to `Debug`.
    pub fn interrupt_gates(&self) -> Vec<&str> {
        self.interrupt_before.iter().map(String::as_str).collect()
    }

    /// Render the graph as a [Mermaid](https://mermaid.js.org) flowchart, a deterministic
    /// review artifact built on [`topology`](Self::topology): nodes sorted by name, an
    /// interrupt-before gate drawn as a hexagon, and a conditional edge drawn dashed into
    /// an unlabelled `?` (a router's real target depends on state, so none is fabricated).
    ///
    /// ```
    /// # use polarstrike_agentic::graph::{END, FnNode, Graph, GraphBuildError, GraphState, NodeError};
    /// # #[derive(Clone)]
    /// # struct Count(u32);
    /// # impl GraphState for Count { type Update = u32; fn apply(&mut self, u: u32) { self.0 += u; } }
    /// let graph = Graph::builder()
    ///     .node(FnNode::new("plan", |_s: Count| async { Ok::<_, NodeError>(1) }))
    ///     .node(FnNode::new("act", |_s: Count| async { Ok::<_, NodeError>(1) }))
    ///     .entry("plan")
    ///     .edge("plan", "act")
    ///     .edge("act", END)
    ///     .interrupt_before("act")
    ///     .build()?;
    /// let mermaid = graph.to_mermaid();
    /// assert!(mermaid.starts_with("flowchart TD"));
    /// assert!(mermaid.contains("n0{{\"act\"}}")); // the approval gate is a hexagon
    /// assert!(mermaid.contains("n1 --> n0")); // plan → act
    /// # Ok::<(), GraphBuildError>(())
    /// ```
    pub fn to_mermaid(&self) -> String {
        let topology = self.topology();
        let ids: BTreeMap<&str, String> = topology
            .iter()
            .enumerate()
            .map(|(index, (name, _))| (name.as_str(), format!("n{index}")))
            .collect();
        let has_conditional = topology
            .iter()
            .any(|(_, shape)| matches!(shape, EdgeShape::Conditional));
        let has_end_edge = topology.iter().any(|(_, shape)| match shape {
            EdgeShape::Static(targets) => targets.iter().any(|target| target == END),
            EdgeShape::Conditional => false,
        });
        let mut out = String::from("flowchart TD\n");
        if !self.interrupt_before.is_empty() {
            out.push_str(
                "    %% hexagon = interrupt-before gate: the run pauses for a human first\n",
            );
        }
        if has_conditional {
            out.push_str(
                "    %% dashed edge into ? = conditional: targets picked from state at run time\n",
            );
        }
        for (name, _) in &topology {
            let id = &ids[name.as_str()];
            let label = mermaid_escape(name);
            if self.interrupt_before.contains(name) {
                out.push_str(&format!("    {id}{{{{\"{label}\"}}}}\n"));
            } else {
                out.push_str(&format!("    {id}[\"{label}\"]\n"));
            }
        }
        if has_end_edge {
            out.push_str("    finish((END))\n");
        }
        out.push_str(&format!(
            "    start((start)) --> {}\n",
            ids[self.entry.as_str()]
        ));
        for (index, (name, shape)) in topology.iter().enumerate() {
            let id = &ids[name.as_str()];
            match shape {
                EdgeShape::Static(targets) => {
                    for target in targets {
                        if target == END {
                            out.push_str(&format!("    {id} --> finish\n"));
                        } else {
                            out.push_str(&format!("    {id} --> {}\n", ids[target.as_str()]));
                        }
                    }
                }
                EdgeShape::Conditional => {
                    out.push_str(&format!("    {id} -.-> c{index}{{\"?\"}}\n"));
                }
            }
        }
        out
    }

    /// Render the graph in [Graphviz](https://graphviz.org) DOT, the same deterministic
    /// shape as [`to_mermaid`](Self::to_mermaid): nodes sorted by name (boxes; a hexagon
    /// for an interrupt-before gate), a `doublecircle` for [`END`], and a conditional edge
    /// drawn dashed into a diamond `?` rather than pretending to know a router's decision.
    ///
    /// ```
    /// # use polarstrike_agentic::graph::{FnNode, Graph, GraphBuildError, GraphState, NodeError};
    /// # #[derive(Clone)]
    /// # struct Count(u32);
    /// # impl GraphState for Count { type Update = u32; fn apply(&mut self, u: u32) { self.0 += u; } }
    /// let graph = Graph::builder()
    ///     .node(FnNode::new("triage", |_s: Count| async { Ok::<_, NodeError>(1) }))
    ///     .entry("triage")
    ///     .conditional("triage", |_count: &Count| vec![]) // decided from state at run time
    ///     .build()?;
    /// let dot = graph.to_dot();
    /// assert!(dot.starts_with("digraph {"));
    /// assert!(dot.contains("n0 -> c0 [style=dashed];")); // the conditional edge, honestly unlabelled
    /// # Ok::<(), GraphBuildError>(())
    /// ```
    pub fn to_dot(&self) -> String {
        let topology = self.topology();
        let ids: BTreeMap<&str, String> = topology
            .iter()
            .enumerate()
            .map(|(index, (name, _))| (name.as_str(), format!("n{index}")))
            .collect();
        let has_conditional = topology
            .iter()
            .any(|(_, shape)| matches!(shape, EdgeShape::Conditional));
        let has_end_edge = topology.iter().any(|(_, shape)| match shape {
            EdgeShape::Static(targets) => targets.iter().any(|target| target == END),
            EdgeShape::Conditional => false,
        });
        let mut out = String::from("digraph {\n    rankdir=TB;\n");
        if !self.interrupt_before.is_empty() {
            out.push_str(
                "    // hexagon = interrupt-before gate: the run pauses for a human first\n",
            );
        }
        if has_conditional {
            out.push_str(
                "    // dashed edge into \"?\" = conditional: targets picked from state at run time\n",
            );
        }
        out.push_str("    start [shape=point];\n");
        for (name, _) in &topology {
            let id = &ids[name.as_str()];
            let label = dot_escape(name);
            let shape = if self.interrupt_before.contains(name) {
                "hexagon"
            } else {
                "box"
            };
            out.push_str(&format!("    {id} [label=\"{label}\", shape={shape}];\n"));
        }
        for (index, (_, shape)) in topology.iter().enumerate() {
            if matches!(shape, EdgeShape::Conditional) {
                out.push_str(&format!("    c{index} [label=\"?\", shape=diamond];\n"));
            }
        }
        if has_end_edge {
            out.push_str("    finish [label=\"END\", shape=doublecircle];\n");
        }
        out.push_str(&format!("    start -> {};\n", ids[self.entry.as_str()]));
        for (index, (name, shape)) in topology.iter().enumerate() {
            let id = &ids[name.as_str()];
            match shape {
                EdgeShape::Static(targets) => {
                    for target in targets {
                        if target == END {
                            out.push_str(&format!("    {id} -> finish;\n"));
                        } else {
                            out.push_str(&format!("    {id} -> {};\n", ids[target.as_str()]));
                        }
                    }
                }
                EdgeShape::Conditional => {
                    out.push_str(&format!("    {id} -> c{index} [style=dashed];\n"));
                }
            }
        }
        out.push_str("}\n");
        out
    }

    pub(crate) fn node(&self, name: &str) -> Option<&Arc<dyn Node<S>>> {
        self.nodes.get(name)
    }

    pub(crate) fn branch(&self, name: &str) -> Option<&Branch<S>> {
        self.branches.get(name)
    }

    pub(crate) fn is_interrupt_before(&self, name: &str) -> bool {
        self.interrupt_before.contains(name)
    }
}

/// A graph-construction failure, caught at [`build`](GraphBuilder::build), before any run.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GraphBuildError {
    /// No entry node was set.
    #[error("no entry node was set")]
    NoEntry,
    /// The entry node was never registered.
    #[error("entry node `{0}` was not registered")]
    UnknownEntry(String),
    /// An edge starts from a node that was never registered.
    #[error("edge from unknown node `{0}`")]
    UnknownSource(String),
    /// A static edge targets a node that does not exist (and is not `END`).
    #[error("edge from `{from}` targets unknown node `{to}`")]
    UnknownTarget {
        /// The source node.
        from: String,
        /// The missing target.
        to: String,
    },
    /// A registered node has no outgoing branch (a dead end); add an edge, or an edge to
    /// [`END`].
    #[error("node `{0}` has no outgoing edge (add one, or an edge to END)")]
    DanglingNode(String),
    /// No nodes were registered.
    #[error("the graph has no nodes")]
    Empty,
    /// A registered node that nothing can route to, the mirror of
    /// [`DanglingNode`](Self::DanglingNode), and the shape an overwritten edge leaves
    /// behind.
    #[error("node `{0}` is unreachable from the entry node (nothing routes to it)")]
    UnreachableNode(String),
    /// A preset was given colliding node names, e.g. the maker equals the critic, two workers
    /// share a name, or a worker equals the supervisor.
    #[error("colliding node name `{0}`")]
    NameCollision(String),
}

/// A fluent builder for a [`Graph`].
pub struct GraphBuilder<S: GraphState> {
    nodes: BTreeMap<String, Arc<dyn Node<S>>>,
    branches: BTreeMap<String, Branch<S>>,
    interrupt_before: BTreeSet<String>,
    entry: Option<String>,
}

impl<S: GraphState> Default for GraphBuilder<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: GraphState> std::fmt::Debug for GraphBuilder<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphBuilder")
            .field("entry", &self.entry)
            .field("nodes", &self.nodes.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl<S: GraphState> GraphBuilder<S> {
    /// An empty builder.
    pub fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
            branches: BTreeMap::new(),
            interrupt_before: BTreeSet::new(),
            entry: None,
        }
    }

    /// Register a node under its own [`name`](Node::name) (replacing any previous one).
    #[must_use]
    pub fn node(mut self, node: impl Node<S> + 'static) -> Self {
        self.nodes.insert(node.name().to_string(), Arc::new(node));
        self
    }

    /// Register a pre-boxed node (useful for `Arc<dyn Node<S>>` shared across graphs).
    #[must_use]
    pub fn add_node(mut self, node: Arc<dyn Node<S>>) -> Self {
        self.nodes.insert(node.name().to_string(), node);
        self
    }

    /// Set the entry node.
    #[must_use]
    pub fn entry(mut self, name: impl Into<String>) -> Self {
        self.entry = Some(name.into());
        self
    }

    /// A plain edge `from → to` (use [`END`] as `to` to end the path).
    #[must_use]
    /// A second edge from the same node REPLACES the first. It does not fan out; that is
    /// [`fan_out`](Self::fan_out). Whatever the first edge pointed at usually becomes
    /// unreachable, and [`build`](Self::build) refuses that.
    pub fn edge(mut self, from: impl Into<String>, to: impl Into<String>) -> Self {
        self.branches
            .insert(from.into(), Branch::To(vec![to.into()]));
        self
    }

    /// A fan-out edge: after `from`, run all of `targets` concurrently.
    #[must_use]
    pub fn fan_out(
        mut self,
        from: impl Into<String>,
        targets: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.branches.insert(
            from.into(),
            Branch::To(targets.into_iter().map(Into::into).collect()),
        );
        self
    }

    /// A conditional edge: after `from`, `router` picks the next node(s) from the state.
    /// Returning `END` (or an empty vec) ends the path.
    #[must_use]
    pub fn conditional(
        mut self,
        from: impl Into<String>,
        router: impl Fn(&S) -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        self.branches
            .insert(from.into(), Branch::Cond(Box::new(router)));
        self
    }

    /// Pause for a human *before* this node runs (an approval gate). The run yields a
    /// [`GraphTurn::Interrupted`](crate::graph::GraphTurn) / returns
    /// [`GraphOutcome::Interrupted`](crate::graph::GraphOutcome) with a checkpoint; resume
    /// after collecting the human's decision.
    #[must_use]
    pub fn interrupt_before(mut self, name: impl Into<String>) -> Self {
        self.interrupt_before.insert(name.into());
        self
    }

    /// Validate and compile the graph.
    ///
    /// # Errors
    ///
    /// A [`GraphBuildError`] for an empty graph, a missing/unknown entry, an edge from or to
    /// an unknown node, or a node with no outgoing edge.
    pub fn build(self) -> Result<Graph<S>, GraphBuildError> {
        if self.nodes.is_empty() {
            return Err(GraphBuildError::Empty);
        }
        let entry = self.entry.ok_or(GraphBuildError::NoEntry)?;
        if !self.nodes.contains_key(&entry) {
            return Err(GraphBuildError::UnknownEntry(entry));
        }
        for from in self.branches.keys() {
            if !self.nodes.contains_key(from) {
                return Err(GraphBuildError::UnknownSource(from.clone()));
            }
        }
        // Static targets must exist (or be END). Conditional targets are runtime-checked.
        for (from, branch) in &self.branches {
            if let Branch::To(targets) = branch {
                for to in targets {
                    if to != END && !self.nodes.contains_key(to) {
                        return Err(GraphBuildError::UnknownTarget {
                            from: from.clone(),
                            to: to.clone(),
                        });
                    }
                }
            }
        }
        // Every node needs an outgoing branch (no silent dead ends).
        for name in self.nodes.keys() {
            if !self.branches.contains_key(name) {
                return Err(GraphBuildError::DanglingNode(name.clone()));
            }
        }
        // ...and an incoming path, which is the same rule from the other side. A second
        // `edge` from the same node REPLACES the first rather than fanning out (that is
        // `fan_out`), so a consumer who wrote two silently lost one target, and the node it
        // pointed at kept its own outgoing edge, satisfying every check above while nothing
        // could ever route to it. The run then finishes, correctly by its own lights, having
        // skipped a step the author believed was wired in.
        //
        // Sound rather than merely strict: a conditional branch picks its targets from state
        // at runtime, so a node behind one is NOT provably unreachable and must not be
        // refused. Reaching a `Cond` therefore reaches everything, which can only produce
        // false ACCEPTS, the safe direction for a build-time refusal.
        let mut reached: BTreeSet<&str> = BTreeSet::new();
        let mut queue = vec![entry.as_str()];
        while let Some(name) = queue.pop() {
            if !reached.insert(name) {
                continue;
            }
            match self.branches.get(name) {
                Some(Branch::To(targets)) => {
                    queue.extend(targets.iter().map(String::as_str).filter(|t| *t != END));
                }
                Some(Branch::Cond(_)) => {
                    queue.extend(self.nodes.keys().map(String::as_str));
                }
                None => {}
            }
        }
        if let Some(orphan) = self
            .nodes
            .keys()
            .find(|name| !reached.contains(name.as_str()))
        {
            return Err(GraphBuildError::UnreachableNode(orphan.clone()));
        }
        Ok(Graph {
            entry,
            nodes: self.nodes,
            branches: self.branches,
            interrupt_before: self.interrupt_before,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::node::{FnNode, NodeError};
    use crate::graph::{GraphBounds, GraphOutcome, GraphRunner, GraphSession};
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Serialize, Deserialize)]
    struct Tally(u32);
    impl GraphState for Tally {
        type Update = u32;
        fn apply(&mut self, update: u32) {
            self.0 += update;
        }
    }

    /// A node that adds `weight` to the tally. The weight is what makes it observable WHICH
    /// registration actually ran when two share a name.
    fn weighted(name: &'static str, weight: u32) -> impl Node<Tally> {
        FnNode::new(name, move |_s: Tally| {
            std::future::ready(Ok::<_, NodeError>(weight))
        })
    }

    // ---- every build failure is caught before a run, and named by variant ---------------

    #[test]
    fn a_node_nothing_can_route_to_is_refused_the_way_a_dead_end_is() {
        // The mirror of `DanglingNode`, and the shape an overwritten edge leaves behind: a
        // second `edge` from the same node REPLACES the first rather than fanning out, so
        // `keep` below loses its only inbound route while keeping its own outbound one -
        // satisfying every other check in `build`. The run then finishes, correctly by its
        // own lights, having skipped a step its author believed was wired in.
        let orphaned = Graph::builder()
            .node(weighted("start", 1))
            .node(weighted("keep", 2))
            .node(weighted("replace", 3))
            .entry("start")
            .edge("start", "keep")
            .edge("start", "replace") // silently replaces the edge above
            .edge("keep", END)
            .edge("replace", END)
            .build();
        match orphaned {
            Err(GraphBuildError::UnreachableNode(name)) => assert_eq!(name, "keep"),
            other => panic!("an unroutable node must be refused, got {other:?}"),
        }

        // `fan_out` is what the author meant, and it builds.
        Graph::builder()
            .node(weighted("start", 1))
            .node(weighted("keep", 2))
            .node(weighted("replace", 3))
            .entry("start")
            .fan_out("start", ["keep", "replace"])
            .edge("keep", END)
            .edge("replace", END)
            .build()
            .expect("a real fan-out reaches both");

        // And the check must not fire on a node reachable only through a ROUTER. A
        // conditional picks its targets from state at runtime, so `late` is not provably
        // unreachable and refusing it would be a false rejection of a correct graph - the
        // failure mode that would make this check something people work around.
        Graph::builder()
            .node(weighted("start", 1))
            .node(weighted("late", 2))
            .entry("start")
            .conditional("start", |_s: &Tally| vec!["late".to_string()])
            .edge("late", END)
            .build()
            .expect("a node behind a router is not provably unreachable");
    }

    #[test]
    fn a_graph_with_no_nodes_is_refused_before_anything_else() {
        // Emptiness is reported first on purpose: an empty builder has no entry either, and
        // reporting the missing entry would send you chasing the wrong thing.
        let error = GraphBuilder::<Tally>::new().build().unwrap_err();
        assert!(matches!(error, GraphBuildError::Empty), "{error:?}");
        assert_eq!(error.to_string(), "the graph has no nodes");

        let error = GraphBuilder::<Tally>::new().entry("a").build().unwrap_err();
        assert!(matches!(error, GraphBuildError::Empty), "{error:?}");
    }

    #[test]
    fn a_graph_with_nodes_but_no_entry_is_refused() {
        let error = Graph::builder()
            .node(weighted("a", 1))
            .edge("a", END)
            .build()
            .unwrap_err();
        assert!(matches!(error, GraphBuildError::NoEntry), "{error:?}");
        assert_eq!(error.to_string(), "no entry node was set");
    }

    #[test]
    fn an_entry_that_was_never_registered_is_refused_by_name() {
        // The failure mode this closes: a renamed or mistyped entry would otherwise leave a
        // graph whose very first frontier points at nothing.
        let error = Graph::builder()
            .node(weighted("a", 1))
            .entry("start")
            .edge("a", END)
            .build()
            .unwrap_err();
        match error {
            GraphBuildError::UnknownEntry(name) => assert_eq!(name, "start"),
            other => panic!("expected UnknownEntry, got {other:?}"),
        }
    }

    #[test]
    fn an_edge_from_an_unregistered_node_is_refused_by_name() {
        // Dead wiring: nothing can ever leave a node that does not exist, so an edge from
        // one is a mistake in the author's model of the graph, not a no-op.
        let error = Graph::builder()
            .node(weighted("a", 1))
            .entry("a")
            .edge("a", END)
            .edge("ghost", "a")
            .build()
            .unwrap_err();
        match error {
            GraphBuildError::UnknownSource(name) => assert_eq!(name, "ghost"),
            other => panic!("expected UnknownSource, got {other:?}"),
        }
    }

    #[test]
    fn a_static_edge_to_a_node_that_does_not_exist_is_refused_with_both_ends() {
        let error = Graph::builder()
            .node(weighted("a", 1))
            .entry("a")
            .fan_out("a", ["b", END])
            .build()
            .unwrap_err();
        match error {
            GraphBuildError::UnknownTarget { from, to } => {
                assert_eq!(from, "a");
                assert_eq!(to, "b");
                assert_eq!(
                    GraphBuildError::UnknownTarget { from, to }.to_string(),
                    "edge from `a` targets unknown node `b`"
                );
            }
            other => panic!("expected UnknownTarget, got {other:?}"),
        }
        // END is a reserved target, not a missing node, the same check must not reject it.
        assert!(
            Graph::builder()
                .node(weighted("a", 1))
                .entry("a")
                .edge("a", END)
                .build()
                .is_ok()
        );
    }

    #[test]
    fn a_node_with_no_outgoing_edge_is_refused_rather_than_silently_dead_ending() {
        let error = Graph::builder()
            .node(weighted("a", 1))
            .node(weighted("b", 1))
            .entry("a")
            .edge("a", "b") // b is reachable but goes nowhere
            .build()
            .unwrap_err();
        match error {
            GraphBuildError::DanglingNode(name) => assert_eq!(name, "b"),
            other => panic!("expected DanglingNode, got {other:?}"),
        }
        assert_eq!(
            GraphBuildError::DanglingNode("b".into()).to_string(),
            "node `b` has no outgoing edge (add one, or an edge to END)"
        );
    }

    #[tokio::test]
    async fn a_router_naming_a_node_that_does_not_exist_fails_the_run_not_the_build() {
        // A router picks from the STATE, so its targets are not knowable statically.
        // Rejecting this at build time would make data-dependent routing impossible; the
        // check moves to the run, where the name is finally known.
        let graph = Graph::builder()
            .node(weighted("a", 1))
            .entry("a")
            .conditional("a", |_s: &Tally| vec!["decided_at_runtime".to_string()])
            .build()
            .expect("conditional targets are runtime-checked, not build-checked");
        let mut session = GraphSession::new(&graph, GraphBounds::default(), Tally(0));
        match GraphRunner::new().run(&mut session).await {
            GraphOutcome::Failed { error, .. } => assert_eq!(
                error.to_string(),
                "graph routed to unknown node `decided_at_runtime`"
            ),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    // ---- what a built graph, and a half-built one, report about themselves --------------

    #[test]
    fn a_branch_debug_view_shows_static_targets_and_does_not_fake_a_routers_decision() {
        let static_branch: Branch<Tally> = Branch::To(vec!["left".into(), END.to_string()]);
        let rendered = format!("{static_branch:?}");
        assert!(rendered.starts_with("To"), "{rendered}");
        assert!(rendered.contains("left"), "{rendered}");
        assert!(rendered.contains(END), "{rendered}");

        let router: Branch<Tally> = Branch::Cond(Box::new(|_s: &Tally| vec!["left".to_string()]));
        let rendered = format!("{router:?}");
        assert!(rendered.starts_with("Cond"), "{rendered}");
        assert!(
            !rendered.contains("left"),
            "a router's target depends on state; printing one would be a lie: {rendered}"
        );
    }

    #[test]
    fn a_built_graph_reports_its_shape_and_its_approval_gates() {
        let graph = Graph::builder()
            .node(weighted("collect", 1))
            .node(weighted("decide", 2))
            .entry("collect")
            .edge("collect", "decide")
            .edge("decide", END)
            .interrupt_before("decide")
            .build()
            .unwrap();
        assert_eq!(graph.entry(), "collect");
        assert_eq!(graph.node_names(), vec!["collect", "decide"]);
        assert!(graph.node("collect").is_some());
        assert!(graph.node("ghost").is_none());
        match graph.branch("collect") {
            Some(Branch::To(targets)) => assert_eq!(targets, &vec!["decide".to_string()]),
            other => panic!("expected a static edge, got {other:?}"),
        }
        assert!(graph.branch("ghost").is_none());
        assert!(graph.is_interrupt_before("decide"));
        assert!(!graph.is_interrupt_before("collect"));

        let rendered = format!("{graph:?}");
        assert!(rendered.contains("entry: \"collect\""), "{rendered}");
        assert!(rendered.contains("\"decide\""), "{rendered}");
        // Where the run pauses for a human is part of the shape a reviewer must see.
        assert!(
            rendered.contains("interrupt_before: {\"decide\"}"),
            "{rendered}"
        );
    }

    #[test]
    fn a_default_builder_is_empty_and_its_debug_view_reports_what_is_registered_so_far() {
        let empty = GraphBuilder::<Tally>::default();
        let rendered = format!("{empty:?}");
        assert!(rendered.contains("entry: None"), "{rendered}");
        assert!(rendered.contains("nodes: []"), "{rendered}");
        assert!(matches!(empty.build(), Err(GraphBuildError::Empty)));

        let partial = GraphBuilder::<Tally>::default()
            .node(weighted("a", 1))
            .entry("a");
        let rendered = format!("{partial:?}");
        assert!(rendered.contains("entry: Some(\"a\")"), "{rendered}");
        assert!(rendered.contains("nodes: [\"a\"]"), "{rendered}");
    }

    #[tokio::test]
    async fn registering_a_name_twice_replaces_the_node_and_the_replacement_is_what_runs() {
        // Last registration wins, and it is the one that RUNS. That second half is the part
        // a silent collision would otherwise hide behind a graph that still looks correct.
        let graph = Graph::builder()
            .node(weighted("a", 1))
            .node(weighted("a", 40))
            .add_node(Arc::new(weighted("b", 2)))
            .entry("a")
            .edge("a", "b")
            .edge("b", END)
            .build()
            .unwrap();
        assert_eq!(graph.node_names(), vec!["a", "b"]);
        let mut session = GraphSession::new(&graph, GraphBounds::default(), Tally(0));
        match GraphRunner::new().run(&mut session).await {
            GraphOutcome::Finished { state } => assert_eq!(state.0, 42),
            other => panic!("expected Finished, got {other:?}"),
        }
    }

    // ---- the exportable shape: topology, gates, and the two renderers ------------------

    #[test]
    fn the_topology_lists_every_edge_sorted_and_never_fabricates_a_routers_target() {
        // The shape is the review artifact for wiring the reviewer may not have written
        // (presets and subgraphs wire edges inside the crate). A fabricated conditional
        // target would defeat the point: reviewers act on what the export claims.
        let graph = Graph::builder()
            .node(weighted("collect", 1))
            .node(weighted("decide", 1))
            .node(weighted("act", 1))
            .entry("collect")
            .fan_out("collect", ["decide", "decide", "act"]) // duplicate wiring, one edge
            .conditional("decide", |_s: &Tally| vec!["act".to_string()])
            .edge("act", END)
            .build()
            .unwrap();
        assert_eq!(
            graph.topology(),
            vec![
                ("act".to_string(), EdgeShape::Static(vec![END.to_string()])),
                (
                    "collect".to_string(),
                    EdgeShape::Static(vec!["act".to_string(), "decide".to_string()])
                ),
                ("decide".to_string(), EdgeShape::Conditional),
            ]
        );
    }

    #[test]
    fn interrupt_gates_are_reported_sorted_beside_the_topology() {
        // The crate's own Debug test calls the gates part of the shape a reviewer must
        // see; the programmatic export must carry them too, not leave them to Debug.
        let graph = Graph::builder()
            .node(weighted("b_act", 1))
            .node(weighted("a_act", 1))
            .entry("a_act")
            .edge("a_act", "b_act")
            .edge("b_act", END)
            .interrupt_before("b_act")
            .interrupt_before("a_act")
            .build()
            .unwrap();
        assert_eq!(graph.interrupt_gates(), vec!["a_act", "b_act"]);
    }

    #[test]
    fn the_mermaid_render_is_pinned_and_shows_gates_and_conditionals_distinctly() {
        // Pinned byte-for-byte: a review artifact that drifts between builds cannot be
        // diffed, and every stored approval would churn. The conditional edge ends in an
        // unlabelled `?`, showing WHERE the run can branch without faking the decision.
        let graph = Graph::builder()
            .node(weighted("make", 1))
            .node(weighted("critique", 1))
            .entry("make")
            .edge("make", "critique")
            .conditional("critique", |_s: &Tally| vec![END.to_string()])
            .interrupt_before("make")
            .build()
            .unwrap();
        let expected = r#"flowchart TD
    %% hexagon = interrupt-before gate: the run pauses for a human first
    %% dashed edge into ? = conditional: targets picked from state at run time
    n0["critique"]
    n1{{"make"}}
    start((start)) --> n1
    n0 -.-> c0{"?"}
    n1 --> n0
"#;
        assert_eq!(graph.to_mermaid(), expected);
    }

    #[test]
    fn the_dot_render_pins_the_same_shape_for_graphviz() {
        let graph = Graph::builder()
            .node(weighted("triage", 1))
            .node(weighted("contain", 1))
            .entry("triage")
            .conditional("triage", |_s: &Tally| vec!["contain".to_string()])
            .edge("contain", END)
            .build()
            .unwrap();
        let expected = r#"digraph {
    rankdir=TB;
    // dashed edge into "?" = conditional: targets picked from state at run time
    start [shape=point];
    n0 [label="contain", shape=box];
    n1 [label="triage", shape=box];
    c1 [label="?", shape=diamond];
    finish [label="END", shape=doublecircle];
    start -> n1;
    n0 -> finish;
    n1 -> c1 [style=dashed];
}
"#;
        assert_eq!(graph.to_dot(), expected);
    }

    #[test]
    fn the_dot_render_covers_every_shape_at_once_gate_plain_edge_and_conditional() {
        // The two pinned renders above each exercise part of the writer: one has a gate, the
        // other an END edge, and NEITHER has a plain node-to-node edge. Three branches went
        // out untested as a result, the gate's `hexagon`, the plain `a -> b` edge, and the
        // `Conditional` arm of the END-edge scan, which the other graph short-circuits past
        // because its END-carrying node sorts first.
        //
        // Ordering is load-bearing here: `a_cond` sorts ahead of `z_last`, so the scan reads
        // a conditional BEFORE it finds the END edge and cannot skip that arm.
        let graph = Graph::builder()
            .node(weighted("a_cond", 1))
            .node(weighted("m_mid", 1))
            .node(weighted("z_last", 1))
            .entry("a_cond")
            .conditional("a_cond", |_s: &Tally| vec!["m_mid".to_string()])
            .edge("m_mid", "z_last")
            .edge("z_last", END)
            .interrupt_before("m_mid")
            .build()
            .unwrap();
        let expected = r#"digraph {
    rankdir=TB;
    // hexagon = interrupt-before gate: the run pauses for a human first
    // dashed edge into "?" = conditional: targets picked from state at run time
    start [shape=point];
    n0 [label="a_cond", shape=box];
    n1 [label="m_mid", shape=hexagon];
    n2 [label="z_last", shape=box];
    c0 [label="?", shape=diamond];
    finish [label="END", shape=doublecircle];
    start -> n0;
    n0 -> c0 [style=dashed];
    n1 -> n2;
    n2 -> finish;
}
"#;
        assert_eq!(graph.to_dot(), expected);
    }

    #[test]
    fn a_node_name_with_quotes_cannot_break_out_of_a_render_label() {
        // Node names are consumer input to the render. An unescaped quote would let a
        // name terminate its label early and inject arbitrary graph syntax into a review
        // artifact, the diagram would no longer show what the graph does.
        let name = r#"say "hi""#;
        let graph = Graph::builder()
            .node(weighted(name, 1))
            .entry(name)
            .edge(name, END)
            .build()
            .unwrap();
        let mermaid = graph.to_mermaid();
        assert!(
            mermaid.contains(r##"n0["say #quot;hi#quot;"]"##),
            "{mermaid}"
        );
        let dot = graph.to_dot();
        assert!(
            dot.contains(r#"n0 [label="say \"hi\"", shape=box];"#),
            "{dot}"
        );
    }
}
