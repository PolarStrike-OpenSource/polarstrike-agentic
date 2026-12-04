//! The sans-IO graph executor: a resumable state machine the driver advances, one
//! super-step at a time. It performs no IO, it hands the driver a [`GraphTurn`] (run these
//! nodes, pause for a human, finished, or stopped) and the driver runs the node bodies and
//! feeds their results back. Same inversion as [`AgenticSession`](crate::session::AgenticSession):
//! testable without a network, relayable, and checkpointable.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::GraphState;
use super::build::{Branch, END, Graph};
use crate::step::Usage;

/// The budget envelope for one graph run, the graph-level analogue of
/// [`Bounds`](crate::bounds::Bounds). A runaway workflow (a cycle that never converges, a
/// fan-out that explodes) becomes an honest [`GraphStopReason`], never an infinite loop.
///
/// Every field has a `with_*` builder, so configuration composes from
/// `GraphBounds::default()` without a struct literal, a future ceiling is then an additive
/// change for every consumer instead of a source break. The fields stay `pub` (and the
/// struct exhaustive) on purpose: bounds are plain data, and a consumer that writes a full
/// literal is opting into a compile error when the envelope grows.
///
/// That contract is why the builders exist at all. Its session twin has carried them since
/// it shipped and rests its exhaustiveness on them; this type had none, so its literal was
/// the *only* way to configure a graph and "opting in" was not a choice anyone made. The
/// day it gained [`pricing`](GraphBounds::pricing) every consumer broke with nowhere to
/// move to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphBounds {
    /// Maximum super-steps (BSP rounds) before the run stops, the coarse cycle bound.
    pub max_super_steps: u32,
    /// Maximum times any single node may run, the fine cycle bound.
    pub max_node_visits: u32,
    /// Maximum nodes in one frontier (fan-out width cap).
    pub max_frontier: usize,
    /// Wall-clock ceiling for the whole run.
    pub wall_clock: Duration,
    /// Cumulative tokens across every node that reports spend
    /// ([`Node::run_metered`](crate::graph::Node::run_metered)).
    ///
    /// The other four ceilings bound a run's *shape* and none of them can tell eight cheap
    /// nodes from eight nodes each carrying a 200k-token context, the same argument the
    /// session bounds make for one loop, with more force here, because a graph is where
    /// per-node budgets multiply. A node that makes no model calls accrues nothing, so this
    /// only binds graphs that actually spend.
    #[serde(default = "default_graph_tokens")]
    pub max_total_tokens: u64,
    /// Cumulative accrued cost, in micro-currency, across the run.
    ///
    /// Enforceable only when *something* prices the tokens, see
    /// [`pricing`](GraphBounds::pricing) for which side does it. With neither the graph nor
    /// its nodes priced, accrued cost stays zero and this ceiling never fires; the token
    /// ceiling always applies and is the one to set when you have no rates.
    #[serde(default = "default_graph_cost")]
    pub max_cost_micros: u64,
    /// Rates for the workflow as a whole, priced by the graph rather than by its nodes.
    ///
    /// **Who prices is exclusive, and that is the point.** With `None` (the default) the
    /// graph trusts each node's reported [`Usage::cost_micros`](crate::step::Usage) and sums
    /// it. With `Some(table)` the graph prices every node's reported tokens itself and
    /// **ignores** what the nodes charged. There is no mode where both apply, because the
    /// obvious heuristic, "price it if the node reported zero", silently double-charges a
    /// node whose model genuinely is free, and silently trusts a node whose table was
    /// misconfigured to zero. One owner per number.
    ///
    /// This exists because a graph cost ceiling without it is close to inert in practice: it
    /// binds only if every node was independently handed a [`PricingTable`](crate::bounds::PricingTable), so a workflow
    /// wanting one spend ceiling had to repeat one table across every node it composed, and
    /// forgetting one node did not fail, it just quietly stopped counting that node.
    ///
    /// A graph-owned table prices at [`PricingTable::default`](crate::bounds::PricingTable)'s
    /// rate rather than per model: the graph receives a node's `Usage` already aggregated
    /// across that node's rounds, with no model id attached, so there is nothing to resolve
    /// a per-model rate against. Price per model in the nodes' own
    /// [`Bounds`](crate::bounds::Bounds) when the distinction matters to you.
    #[serde(default)]
    pub pricing: Option<crate::bounds::PricingTable>,
}

/// The default aggregate token ceiling, see [`GraphBounds::max_total_tokens`].
fn default_graph_tokens() -> u64 {
    1_000_000
}

/// The default aggregate cost ceiling, see [`GraphBounds::max_cost_micros`].
fn default_graph_cost() -> u64 {
    20_000_000
}

impl Default for GraphBounds {
    fn default() -> Self {
        Self {
            max_super_steps: 50,
            max_node_visits: 25,
            max_frontier: 32,
            wall_clock: Duration::from_secs(600),
            max_total_tokens: default_graph_tokens(),
            max_cost_micros: default_graph_cost(),
            pricing: None,
        }
    }
}

impl GraphBounds {
    /// Replace the super-step ceiling, the coarse cycle bound.
    #[must_use]
    pub const fn with_max_super_steps(mut self, steps: u32) -> Self {
        self.max_super_steps = steps;
        self
    }

    /// Replace the per-node visit cap, the fine cycle bound.
    #[must_use]
    pub const fn with_max_node_visits(mut self, visits: u32) -> Self {
        self.max_node_visits = visits;
        self
    }

    /// Replace the fan-out width cap.
    #[must_use]
    pub const fn with_max_frontier(mut self, width: usize) -> Self {
        self.max_frontier = width;
        self
    }

    /// Replace the wall-clock ceiling for the whole run.
    #[must_use]
    pub const fn with_wall_clock(mut self, limit: Duration) -> Self {
        self.wall_clock = limit;
        self
    }

    /// Replace the aggregate token ceiling.
    #[must_use]
    pub const fn with_max_total_tokens(mut self, tokens: u64) -> Self {
        self.max_total_tokens = tokens;
        self
    }

    /// Replace the aggregate cost ceiling. Enforceable only when something prices the
    /// tokens, see [`pricing`](GraphBounds::pricing).
    #[must_use]
    pub const fn with_max_cost_micros(mut self, micros: u64) -> Self {
        self.max_cost_micros = micros;
        self
    }

    /// Price the workflow at the graph level, ignoring what its nodes charged.
    ///
    /// Read [`pricing`](GraphBounds::pricing) before reaching for this: it makes the graph
    /// the sole owner of cost for the run.
    #[must_use]
    pub fn with_pricing(mut self, pricing: crate::bounds::PricingTable) -> Self {
        self.pricing = Some(pricing);
        self
    }

    /// Whether the cost ceiling can actually fire.
    ///
    /// `false` means [`max_cost_micros`](GraphBounds::max_cost_micros) is inert **from the
    /// graph's side**: nothing here prices anything, so cost accrues only from what the
    /// nodes themselves report, and a workflow composed of unpriced nodes will run past any
    /// figure set here without stopping. A cost ceiling that cannot fire looks exactly like
    /// one that has not fired yet, which is the whole reason this is worth asking.
    ///
    /// `true` means a non-free table is attached and the graph prices every reported token
    /// itself. It says nothing about the nodes: they may be priced too (their figures are
    /// then ignored, one owner per number) or not at all.
    #[must_use]
    pub fn cost_ceiling_is_enforceable(&self) -> bool {
        self.pricing.as_ref().is_some_and(|table| !table.is_free())
    }
}

/// Why a graph run stopped without reaching the end, always honest, never a fabricated
/// result; the consumer owns the fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum GraphStopReason {
    /// The super-step budget was exhausted.
    SuperStepsExhausted,
    /// A node reached its visit cap (a cycle that did not converge).
    NodeVisitCapReached,
    /// A frontier exceeded the fan-out width cap.
    FrontierTooWide,
    /// The run exceeded its wall-clock ceiling.
    WallClockExceeded,
    /// Cumulative tokens across the run reached
    /// [`GraphBounds::max_total_tokens`](GraphBounds::max_total_tokens).
    TokenBudgetExhausted,
    /// Cumulative cost across the run reached
    /// [`GraphBounds::max_cost_micros`](GraphBounds::max_cost_micros).
    CostBudgetExhausted,
    /// The driver gave the run up. **No ceiling was reached.**
    ///
    /// The graph twin of [`StopReason::Cancelled`](crate::bounds::StopReason::Cancelled), and
    /// the reason [`stop_now`](GraphSession::stop_now) was missing: it is documented as the
    /// honest way for a driver to say a run was given up, and every reason it would accept
    /// claimed a budget the run had not spent. A supervisor cancelling a workflow had to
    /// report a fabricated exhaustion, in an enum whose own contract is *always honest,
    /// never a fabricated result*.
    Cancelled,
}

impl fmt::Display for GraphStopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::SuperStepsExhausted => "super-step budget exhausted",
            Self::NodeVisitCapReached => "node visit cap reached",
            Self::FrontierTooWide => "frontier exceeded the fan-out width cap",
            Self::WallClockExceeded => "wall clock exceeded",
            Self::TokenBudgetExhausted => "token budget exhausted",
            Self::CostBudgetExhausted => "cost budget exhausted",
            Self::Cancelled => "given up by its driver",
        };
        f.write_str(text)
    }
}

impl GraphStopReason {
    /// Whether this stop was caused by a *spend* ceiling rather than by the shape of the run.
    ///
    /// The twin of [`StopReason::is_budget`](crate::bounds::StopReason::is_budget), which the
    /// session half has had since it shipped. A consumer routing stops needs the same
    /// question answered here, more so, because a graph is where per-node budgets multiply,
    /// so a workflow is the shape most likely to stop on spend. Without it the only way to
    /// ask was to match the variants, which `#[non_exhaustive]` makes a wildcard: every new
    /// spend reason would silently route as “not spend”.
    #[must_use]
    pub const fn is_budget(&self) -> bool {
        matches!(self, Self::TokenBudgetExhausted | Self::CostBudgetExhausted)
    }
}

/// What kind of graph audit record this is.
///
/// **Deliberately exhaustive, do not add `#[non_exhaustive]`, and this paragraph is why.**
///
/// Its twin [`StepKind`](crate::step::StepKind) *is* `non_exhaustive`, with a written reason:
/// the audit taxonomy is grow-prone, so consumer `match`es should carry a wildcard rather
/// than break on each addition. The same reason appears to apply here, this enum has already
/// grown once (`Interrupted` arrived with human-in-the-loop), and the record type below even
/// says "like its twin it grows". Every signal points at making the two agree.
///
/// The signals are wrong, because the openness here is load-bearing.
/// `wire_compatibility::the_node_record_kind_wire_tokens_are_pinned` matches this enum
/// exhaustively **from outside the crate**, so a new kind fails to compile there until its
/// serde token is pinned, and that token lands in consumers' databases and queries.
/// `StepKind` and `GraphStopReason` cannot be guarded that way *because* they are
/// `non_exhaustive`; their completeness is forced by in-crate tables instead, which is the
/// weaker arrangement. Closing this asymmetry would trade a compiler-enforced guard for a
/// hand-maintained one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRecordKind {
    /// A node ran and produced an update.
    Ran,
    /// The run paused at a human-in-the-loop interrupt.
    Interrupted,
    /// A node's body errored (the run then fails fast).
    Failed,
    /// A framework note (resume, stop, finish).
    Note,
}

/// One graph-level audit record, the workflow analogue of
/// [`StepRecord`](crate::step::StepRecord). Emitted by the session; persisted by the runner
/// as the run happens.
///
/// Like its twin it grows: it gained run identity and a timestamp after shipping, all under
/// `#[serde(default)]` so persisted rows survive. The same two construction styles are
/// supported on purpose, [`NodeRecord::new`] plus `with_*`/[`stamped`](NodeRecord::stamped)
/// for fixtures and replay harnesses that want immunity to that growth, and the full struct
/// literal (the fields stay `pub`, the struct exhaustive) for persistence layers that *want*
/// a compile error the day the audit schema gains a field they do not store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeRecord {
    /// Monotonic sequence within the run, starting at 1.
    pub seq: u32,
    /// The super-step this record belongs to.
    pub super_step: u32,
    /// The node name (or a marker like `"__graph__"` for framework notes).
    pub node: String,
    /// The record kind.
    pub kind: NodeRecordKind,
    /// A one-line note on what happened.
    #[serde(default)]
    pub note: Option<String>,
    /// How long the node ran, when the driver reported it.
    #[serde(default)]
    pub duration: Option<Duration>,
    /// The run this record belongs to, stamped by the driver.
    ///
    /// A graph's records had **no identity at all**: `seq` restarts at 1 per run, so two
    /// runs sharing a recorder interleaved rows carrying identical numbers with nothing
    /// saying which run wrote them, the same defect [`StepRecord`](crate::step::StepRecord) carried until it gained
    /// these fields, left behind in its twin.
    ///
    /// It is also the join key. A graph writes node records here while its
    /// [`AgenticNode`](crate::graph::AgenticNode)s write their inner steps to a
    /// [`Recorder`](crate::record::Recorder); without a shared run id there is no way to ask
    /// what a node actually *did*.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The realm the run acted for, when scoped.
    ///
    /// **Serializes as `realm`.** It briefly did not: the `tenant` -> `realm` rename kept
    /// `#[serde(rename = "tenant")]` so that already-written trails would keep loading. That
    /// reasoning holds once a version is published and stops holding before it is, the crate
    /// has never been released, so the only thing the old wire name protected was a
    /// compatibility that had no one on the other side of it, at the cost of a field whose
    /// Rust name and JSON key disagree forever. Changed while it is free. Pinned by
    /// `tests/wire_compatibility.rs`; see `STABILITY.md` section 2 for the migration note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realm: Option<String>,
    /// The principal the run acted for, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    /// Wall-clock milliseconds since the Unix epoch when the driver persisted this record.
    ///
    /// A driver fact, like the identity above: the sans-IO session has no clock, and
    /// `super_step` orders records within one run but says nothing across runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at_ms: Option<u64>,
    /// Which nested graph wrote this record, `None` for the run's own graph, otherwise the
    /// `/`-joined path of [`SubgraphNode`](crate::graph::SubgraphNode) names enclosing it.
    ///
    /// **`seq` is unique per graph, not per run**, and a subgraph runs a graph of its own. So
    /// one run recorded through one sink wrote a `seq` 1 for the parent and a `seq` 1 for the
    /// child, and the two `__graph__` notes closing them were identical in *every* field:
    /// same run, same seq, same node, same kind. `WHERE run_id = ? AND seq = 2` returned two
    /// rows with nothing to tell them apart. That is the same ambiguity the identity fields
    /// exist to remove between two runs, recurring inside one run across two layers, and it
    /// appeared in the configuration
    /// [`SubgraphNode::with_recorder`](crate::graph::SubgraphNode::with_recorder) recommends.
    ///
    /// The joinable key is `(run_id, scope, seq)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl NodeRecord {
    /// A record with only the fields the kernel always knows. Optional detail goes on
    /// afterwards via `with_*` and [`stamped`](NodeRecord::stamped).
    #[must_use]
    pub fn new(seq: u32, super_step: u32, node: impl Into<String>, kind: NodeRecordKind) -> Self {
        Self {
            seq,
            super_step,
            node: node.into(),
            kind,
            note: None,
            duration: None,
            run_id: None,
            realm: None,
            principal: None,
            recorded_at_ms: None,
            scope: None,
        }
    }

    /// Attach the one-line note describing what happened.
    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// Attach how long the node ran, when the driver timed it.
    #[must_use]
    pub fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = Some(duration);
        self
    }

    /// Stamp identity and time onto a record on its way to the sink.
    ///
    /// Mirrors [`StepRecord::stamped`](crate::step::StepRecord::stamped), and for the same
    /// reason: the graph session emits *what happened*, and only the driver knows who the
    /// run acted for and what time it is. Putting either in the kernel would hand it an
    /// authority object and a clock it is defined not to have.
    #[must_use]
    pub fn stamped(
        mut self,
        run_id: Option<&str>,
        realm: Option<&str>,
        principal: Option<&str>,
        recorded_at_ms: Option<u64>,
    ) -> Self {
        self.run_id = run_id.map(str::to_string);
        self.realm = realm.map(str::to_string);
        self.principal = principal.map(str::to_string);
        self.recorded_at_ms = recorded_at_ms;
        self
    }

    /// Mark which nested graph wrote this record. Framework-managed; a
    /// [`SubgraphNode`](crate::graph::SubgraphNode) sets it on the graph it runs.
    pub(crate) fn within(mut self, scope: Option<&str>) -> Self {
        self.scope = scope.map(str::to_string);
        self
    }
}

/// The result of running one node, fed back to the session in frontier order.
pub struct NodeOutcome<S: GraphState> {
    /// The node that ran.
    pub node: String,
    /// The update it produced (folded into the state via the reducer).
    pub update: S::Update,
    /// How long it took, if the driver timed it.
    pub duration: Option<Duration>,
}

impl<S: GraphState> fmt::Debug for NodeOutcome<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeOutcome")
            .field("node", &self.node)
            .field("duration", &self.duration)
            .finish_non_exhaustive()
    }
}

/// What the driver must do next.
///
/// **Deliberately exhaustive**, no `#[non_exhaustive]`. This enum *is* the sans-IO
/// protocol between session and driver: a driver that cannot handle a state cannot drive
/// the session, so a wildcard arm here is a bug by construction. A new turn is a new
/// obligation on every driver, semantically breaking regardless of any attribute, and
/// the compile error on each driver's `match` is precisely the notification wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphTurn {
    /// Run these nodes (concurrently on a fan-out) against the current state, then feed the
    /// results via [`GraphSession::feed_node_results`].
    RunNodes(Vec<String>),
    /// Pause: these interrupt-before nodes are about to run. Present the state to a human,
    /// then call [`GraphSession::resume_from_interrupt`].
    Interrupted(Vec<String>),
    /// The graph reached the end with a final state (read it via [`GraphSession::state`]).
    Finished,
    /// The graph stopped on a budget, an honest exhaustion.
    Stopped(GraphStopReason),
}

/// Driver-misuse errors (feeding the session something it is not awaiting).
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GraphSessionError {
    /// Node results were fed while the session was not awaiting them.
    #[error("graph session is not awaiting node results")]
    NotAwaitingResults,
    /// A resume was attempted while the session was not paused at an interrupt.
    #[error("graph session is not paused at an interrupt")]
    NotAwaitingHuman,
    /// The session already finished or stopped.
    #[error("graph session is over")]
    SessionOver,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum Phase {
    Run,
    AwaitHuman(Vec<String>),
    Over,
}

/// A pause point: everything that IS data about an in-flight graph run, the state, the
/// frontier, super-step and visit counters, consumed wall clock, and any undrained records.
/// It deliberately does NOT carry the [`Graph`] (the nodes + edges): that is *code*,
/// re-supplied at [`GraphSession::resume`], so checkpoints stay plain data.
#[derive(Debug, Clone, Serialize, Deserialize)]
/// # Wire compatibility
///
/// This is durable consumer data, a paused human-in-the-loop workflow can sit in a database
/// for days before anyone approves it, so its serialized shape is a contract, pinned by
/// `tests/wire_compatibility.rs`. The fields that can be absent carry `#[serde(default)]`, so
/// a checkpoint written by an older build still loads; dropping one of those attributes, or
/// adding a *required* field, breaks every stored workflow at deserialize time and does so
/// silently at compile time. That is what the pin exists to make loud.
pub struct GraphCheckpoint<S> {
    /// The shared state at the pause point.
    pub state: S,
    #[serde(default)]
    frontier: Vec<String>,
    #[serde(default)]
    super_step: u32,
    #[serde(default)]
    visits: BTreeMap<String, u32>,
    phase: Phase,
    #[serde(default)]
    interrupt_cleared: bool,
    #[serde(default)]
    stopped: Option<GraphStopReason>,
    #[serde(default)]
    seq: u32,
    /// Wall clock consumed across all segments so far.
    #[serde(default)]
    pub consumed: Duration,
    /// Records emitted but not yet drained/persisted when the checkpoint was taken.
    #[serde(default)]
    pub pending_records: Vec<NodeRecord>,
    /// Spend accrued so far, carried across the pause.
    ///
    /// `#[serde(default)]` so a checkpoint written before aggregate budgets existed still
    /// resumes, as an unspent run, which is the only honest reading of a record that never
    /// stored the figure.
    #[serde(default)]
    pub usage: Usage,
}

/// The sans-IO graph executor. See the module docs for the model.
pub struct GraphSession<'g, S: GraphState> {
    graph: &'g Graph<S>,
    bounds: GraphBounds,
    state: S,
    frontier: Vec<String>,
    super_step: u32,
    visits: BTreeMap<String, u32>,
    phase: Phase,
    interrupt_cleared: bool,
    stopped: Option<GraphStopReason>,
    seq: u32,
    consumed: Duration,
    segment_started: Instant,
    records: Vec<NodeRecord>,
    usage: Usage,
    /// Latch so the unfireable-cost-ceiling warning is said once per run rather than
    /// once per super-step. Not part of any checkpoint: a resumed run re-observes the
    /// condition from its own traffic, which is the honest reading either way.
    #[cfg(feature = "tracing")]
    warned_inert_cost_ceiling: bool,
}

impl<S: GraphState> fmt::Debug for GraphSession<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GraphSession")
            .field("frontier", &self.frontier)
            .field("super_step", &self.super_step)
            .field("phase", &self.phase)
            .field("stopped", &self.stopped)
            .finish_non_exhaustive()
    }
}

impl<'g, S: GraphState> GraphSession<'g, S> {
    /// Start a run over `graph` from `initial_state` under `bounds`.
    pub fn new(graph: &'g Graph<S>, bounds: GraphBounds, initial_state: S) -> Self {
        Self {
            frontier: vec![graph.entry().to_string()],
            graph,
            bounds,
            state: initial_state,
            super_step: 0,
            visits: BTreeMap::new(),
            phase: Phase::Run,
            interrupt_cleared: false,
            stopped: None,
            seq: 0,
            consumed: Duration::ZERO,
            segment_started: Instant::now(),
            records: Vec::new(),
            usage: Usage::default(),
            #[cfg(feature = "tracing")]
            warned_inert_cost_ceiling: false,
        }
    }

    /// The compiled graph this session runs (the driver uses it to fetch node bodies).
    pub fn graph(&self) -> &Graph<S> {
        self.graph
    }

    /// The current shared state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// The number of super-steps completed so far.
    pub fn super_step(&self) -> u32 {
        self.super_step
    }

    /// Consume the session and take the final state.
    pub fn into_state(self) -> S {
        self.state
    }

    /// Drain the audit records emitted since the last drain (the driver persists them).
    pub fn drain_records(&mut self) -> Vec<NodeRecord> {
        std::mem::take(&mut self.records)
    }

    /// Emit a durable record that a node ran, WITHOUT advancing the state machine.
    ///
    /// For the siblings of a failed node. A fan-out super-step runs its nodes concurrently and
    /// only feeds the batch to [`feed_node_results`](Self::feed_node_results) once all of them
    /// return, but a driver that aborts on the first error never reaches that call, so a
    /// sibling which actually executed (and performed real side effects) left no trace in the
    /// audit trail at all. The streamed events showed it finishing while the durable record did
    /// not, which is the worse direction of the two to disagree in.
    ///
    /// This records that it ran and nothing else: no state update is applied, no visit is
    /// counted, and the super-step does not advance, the run is failing, and the record is
    /// there to say what had already happened when it did.
    /// Accrue what a node spent, so the aggregate ceilings can see it.
    ///
    /// Fed by the driver from [`Node::run_metered`](crate::graph::Node::run_metered); a
    /// node that makes no model calls reports nothing and moves none of these counters.
    pub fn accrue_usage(&mut self, usage: &Usage) {
        self.usage.prompt_tokens = self.usage.prompt_tokens.saturating_add(usage.prompt_tokens);
        self.usage.completion_tokens = self
            .usage
            .completion_tokens
            .saturating_add(usage.completion_tokens);
        self.usage.cache_read_tokens = self
            .usage
            .cache_read_tokens
            .saturating_add(usage.cache_read_tokens);
        self.usage.cache_write_tokens = self
            .usage
            .cache_write_tokens
            .saturating_add(usage.cache_write_tokens);
        self.usage.cached_tokens = self.usage.cached_tokens.saturating_add(usage.cached_tokens);
        // Exactly one side prices; see `GraphBounds::pricing`. A graph-owned table replaces
        // the node's own figure rather than adding to it, so composing a priced node into a
        // priced graph cannot double-charge.
        let cost = match &self.bounds.pricing {
            Some(table) => table.rate_for(None).cost_micros_cached(
                usage.prompt_tokens,
                usage.completion_tokens,
                usage.cache_read_tokens,
                usage.cache_write_tokens,
            ),
            None => usage.cost_micros,
        };
        self.usage.cost_micros = self.usage.cost_micros.saturating_add(cost);
        // A cost ceiling this graph cannot enforce. The kernel's twin can only guess, at
        // construction, before anything has run; this is an OBSERVATION, real tokens were
        // reported and the accrued cost is still zero, so neither side priced them. A graph
        // whose nodes price themselves cannot trip this, because a priced node would have
        // made `cost_micros` non-zero on this very line.
        #[cfg(feature = "tracing")]
        if !self.warned_inert_cost_ceiling
            && self.bounds.max_cost_micros != default_graph_cost()
            && !self.bounds.cost_ceiling_is_enforceable()
            && self.usage.cost_micros == 0
            && self.usage.total_tokens() > 0
        {
            self.warned_inert_cost_ceiling = true;
            tracing::warn!(
                max_cost_micros = self.bounds.max_cost_micros,
                total_tokens = self.usage.total_tokens(),
                "a graph cost ceiling is set but nothing priced this run: `GraphBounds::pricing` \
                 is unset and the nodes reported no cost of their own, so accrued cost stays \
                 zero and this ceiling can never fire. Attach a pricing table, price the nodes, \
                 or bound spend with `max_total_tokens`, which always applies."
            );
        }
        self.usage.model_rounds = self.usage.model_rounds.saturating_add(usage.model_rounds);
        self.usage.tool_invocations = self
            .usage
            .tool_invocations
            .saturating_add(usage.tool_invocations);
    }

    /// What the whole run has spent, summed across every node that reported it.
    #[must_use]
    pub fn usage(&self) -> Usage {
        self.usage
    }

    /// Emit a durable record that a node ran, WITHOUT advancing the state machine.
    ///
    /// For the siblings of a failed node. A fan-out super-step runs its nodes concurrently and
    /// only feeds the batch to [`feed_node_results`](Self::feed_node_results) once all of them
    /// return, but a driver that aborts on the first error never reaches that call, so a
    /// sibling which actually executed (and performed real side effects) left no trace in the
    /// audit trail at all. The streamed events showed it finishing while the durable record did
    /// not, which is the worse direction of the two to disagree in.
    ///
    /// This records that it ran and nothing else: no state update is applied, no visit is
    /// counted, and the super-step does not advance, the run is failing, and the record is
    /// there to say what had already happened when it did.
    pub fn record_ran(&mut self, node: &str, duration: Option<Duration>) {
        self.emit(
            node,
            NodeRecordKind::Ran,
            Some(&format!("node `{node}` ran")),
            duration,
        );
    }

    /// Wall-clock budget still available: [`GraphBounds::wall_clock`] minus consumed time,
    /// saturating at zero once exceeded.
    ///
    /// The graph twin of
    /// [`AgenticSession::remaining_wall_clock`](crate::session::AgenticSession::remaining_wall_clock),
    /// and it completes the pair `stop_now` needs. The kernel checks its ceilings only
    /// *between* super-steps, so a node body that outlives the budget inside the driver's IO
    /// is invisible to it. A driver bounds its own work with this and reports an elapse back
    /// through [`stop_now`](GraphSession::stop_now), so the stop lands in the trail rather
    /// than the run merely ceasing.
    ///
    /// [`GraphRunner`](crate::graph::GraphRunner) uses it for exactly that. It reads this
    /// once per super-step and bounds each body by the smaller of it and the node's own
    /// [`timeout`](crate::graph::Node::timeout), then reports the elapse through
    /// [`stop_now`](GraphSession::stop_now). It used to bound bodies by the node's timer
    /// alone, which is a different number with no relation to this one: a node dispatched
    /// just under the ceiling answered only to its own, and node timers compose *upward*
    /// (a retry advertises every attempt, a fallback both bodies), so the overrun grew with
    /// nesting rather than shrinking.
    #[must_use]
    pub fn remaining_wall_clock(&self) -> Duration {
        self.bounds.wall_clock.saturating_sub(self.elapsed())
    }

    /// Record a driver-authored note in the trail **without advancing the run**.
    ///
    /// The graph twin of
    /// [`AgenticSession::record_note`](crate::session::AgenticSession::record_note), and it
    /// was missing: a graph driver could record that a node ran or failed and nothing else,
    /// so a fact only the driver knows, a supervisor cancelling the workflow, a breaker
    /// opening, an approval revoked between super-steps, had nowhere to go.
    ///
    /// Attributed to `"__graph__"` rather than to a node, because it is about the run and not
    /// about any one node's body.
    ///
    /// One argument where the session's takes two: a [`StepRecord`](crate::step::StepRecord)
    /// carries a `title` alongside its note and a [`NodeRecord`] does not, so a second
    /// parameter here would be one this method throws away. Parallel signatures are not worth
    /// a discarded argument.
    pub fn record_note(&mut self, note: &str) {
        self.emit("__graph__", NodeRecordKind::Note, Some(note), None);
    }

    /// Force an honest stop from the driver's side, recording what was in flight.
    ///
    /// The graph twin of
    /// [`AgenticSession::stop_now`](crate::session::AgenticSession::stop_now), and it was
    /// missing, which matters most for exactly the drivers this kernel exists to enable.
    /// A consumer driving the graph by hand (the sans-IO promise: testable without a
    /// network, relayable, checkpointable) has no other way to say a run was given up:
    /// without it the run simply stops existing and the trail's last word is whatever the
    /// previous super-step wrote. The in-crate
    /// [`GraphRunner`](crate::graph::GraphRunner) calls it too, when
    /// [`remaining_wall_clock`](GraphSession::remaining_wall_clock) cuts a body short, a
    /// run out of budget is a stop, not a failing node, and routing it here is what makes
    /// the two indistinguishable to whoever reads the trail.
    ///
    /// The note names the frontier and does **not** claim those nodes did nothing: the driver
    /// held them, and with concurrent dispatch may have completed several before abandoning.
    /// An effectful one among them may well have landed, the same reading the at-most-once
    /// ledger takes of a timed-out call, and the same wording the session's own abandonment
    /// note carries.
    ///
    /// A run that is already over keeps its original reason and emits nothing.
    ///
    /// **When nothing was exceeded, the reason is [`GraphStopReason::Cancelled`]**, this
    /// enum's contract is *always honest, never a fabricated result*, and every other reason
    /// names a ceiling. A supervisor cancelling a workflow had no way to say so without
    /// claiming one.
    pub fn stop_now(&mut self, reason: GraphStopReason) -> GraphTurn {
        if matches!(self.phase, Phase::Over) {
            return GraphTurn::Stopped(self.stopped.unwrap_or(reason));
        }
        // A run paused for a human and a run given up between super-steps are NOT the same
        // event, and here the difference is not a matter of wording.
        //
        // `interrupt_before` holds the pause AHEAD of the flagged nodes, so at an interrupt
        // nothing ran - that is the entire guarantee the gate exists to provide. Reusing the
        // in-flight note would tell an auditor to "treat any effectful one among them as
        // possibly done": a false alarm in the one direction that costs a human an
        // investigation, about the one kind of node a workflow gates precisely because it is
        // dangerous.
        //
        // Found by asking whether a test could tell the two arms apart. On a fan-out where
        // only one node is gated they differ - the frontier holds every node, the phase holds
        // only the flagged ones - and the arm nothing had reached was borrowing the other's
        // meaning.
        if let Phase::AwaitHuman(flagged) = &self.phase {
            let note = format!(
                "The run was given up by its driver while paused for a human before {} \
                 node(s) ({}). None of them ran: `interrupt_before` holds the pause ahead of \
                 the node, so nothing was in flight and no effect can have landed.",
                flagged.len(),
                flagged
                    .iter()
                    .map(|node| format!("`{node}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            self.emit("__graph__", NodeRecordKind::Note, Some(&note), None);
            return self.stop(reason);
        }

        let pending: Vec<String> = self.frontier.clone();
        let note = if pending.is_empty() {
            "The run was given up by its driver between super-steps; nothing was in flight."
                .to_string()
        } else {
            format!(
                "The run was given up by its driver with {} node(s) in flight ({}). Whether \
                 they RAN is not knowable from here - the driver held them and may have \
                 completed some or all - so treat any effectful one among them as possibly \
                 done, exactly as the at-most-once ledger does with a timed-out call.",
                pending.len(),
                pending
                    .iter()
                    .map(|node| format!("`{node}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        self.emit("__graph__", NodeRecordKind::Note, Some(&note), None);
        self.stop(reason)
    }

    /// Emit a durable record that a node's body failed, the driver calls this on a node error
    /// so the audit trail shows WHERE a run died, not merely that it did.
    pub fn record_failure(&mut self, node: &str, message: &str) {
        self.emit(
            node,
            NodeRecordKind::Failed,
            Some(&format!("node `{node}` failed: {message}")),
            None,
        );
    }

    /// Total wall clock consumed across all segments.
    ///
    /// Saturating, exactly like the wall clock [`AgenticSession`](crate::session::AgenticSession)
    /// keeps, and for exactly the same reason: `consumed` arrives from a [`GraphCheckpoint`], which
    /// is `Deserialize`, so its value is whatever the persisted file says. A plain `+`
    /// panics on overflow, turning a corrupt or hostile checkpoint into a crash in the host
    /// process, the one failure mode a library must not have. Saturating makes an absurd
    /// checkpoint trip the wall-clock ceiling and stop the run honestly instead.
    ///
    /// The single-run twin was fixed first and this one was missed, so the guarantee held
    /// for one of two resumable state machines. Both are `pub consumed: Duration` on a
    /// deserializable checkpoint; if a third appears, it needs this too.
    fn elapsed(&self) -> Duration {
        self.consumed.saturating_add(self.segment_started.elapsed())
    }

    /// The pending turn (bounds-checked and phase-aware).
    pub fn start(&mut self) -> GraphTurn {
        match &self.phase {
            Phase::Over => match self.stopped {
                Some(reason) => GraphTurn::Stopped(reason),
                None => GraphTurn::Finished,
            },
            Phase::AwaitHuman(nodes) => GraphTurn::Interrupted(nodes.clone()),
            Phase::Run => self.compute_run_turn(),
        }
    }

    /// Feed the results of the nodes from the last [`GraphTurn::RunNodes`], in frontier
    /// order. Updates fold into the state, then the next frontier is routed.
    ///
    /// # Errors
    ///
    /// [`GraphSessionError::NotAwaitingResults`] if the session is not awaiting node
    /// results, and [`GraphSessionError::SessionOver`] once the run is over.
    pub fn feed_node_results(
        &mut self,
        outcomes: Vec<NodeOutcome<S>>,
    ) -> Result<GraphTurn, GraphSessionError> {
        match self.phase {
            Phase::Run => {}
            Phase::AwaitHuman(_) => return Err(GraphSessionError::NotAwaitingResults),
            Phase::Over => return Err(GraphSessionError::SessionOver),
        }

        // Apply every update (reducer), record each run, count the visit.
        let mut ran: Vec<String> = Vec::with_capacity(outcomes.len());
        for outcome in outcomes {
            self.state.apply(outcome.update);
            // Saturating for the same reason `AgenticSession`'s counters are: `visits` is
            // restored from a `Deserialize` checkpoint, so a persisted file can claim a node
            // has already been visited u32::MAX times.
            let visits = self.visits.entry(outcome.node.clone()).or_insert(0);
            *visits = visits.saturating_add(1);
            self.emit(
                &outcome.node,
                NodeRecordKind::Ran,
                Some(&format!("node `{}` ran", outcome.node)),
                outcome.duration,
            );
            ran.push(outcome.node);
        }
        self.super_step = self.super_step.saturating_add(1);

        // Route to the next frontier (conditional routers see the post-update state).
        let mut next: BTreeSet<String> = BTreeSet::new();
        for node in &ran {
            match self.graph.branch(node) {
                Some(Branch::To(targets)) => {
                    for target in targets {
                        if target != END {
                            next.insert(target.clone());
                        }
                    }
                }
                Some(Branch::Cond(router)) => {
                    for target in router(&self.state) {
                        if target != END {
                            next.insert(target);
                        }
                    }
                }
                None => {}
            }
        }
        // Join barrier: defer any candidate that is a STATIC successor of another candidate in
        // this wave. That predecessor's static edge will re-activate it on the next super-step,
        // so a shared successor runs ONCE, after all its static predecessors, with complete
        // state (correct fan-in even when the converging paths differ in length). If deferring
        // would empty the frontier (a static cycle wholly inside the wave), the wave runs as-is
        // (bounded by the visit cap) rather than deadlocking. Conditional-edge joins can't be
        // barriered statically, synchronize those with equal-length paths or a subgraph.
        let mut frontier: Vec<String> = next.into_iter().collect();
        loop {
            let deferred: Vec<String> = frontier
                .iter()
                .filter(|candidate| {
                    frontier.iter().any(|other| {
                        other != *candidate
                            && matches!(
                                self.graph.branch(other),
                                Some(Branch::To(targets)) if targets.iter().any(|t| t == *candidate)
                            )
                    })
                })
                .cloned()
                .collect();
            if deferred.is_empty() || deferred.len() == frontier.len() {
                break;
            }
            frontier.retain(|node| !deferred.contains(node));
        }
        self.frontier = frontier;
        self.interrupt_cleared = false;
        Ok(self.compute_run_turn())
    }

    /// Resume after a [`GraphTurn::Interrupted`]. Optionally apply a human decision as a
    /// state update, then the paused nodes run normally.
    ///
    /// # Errors
    ///
    /// [`GraphSessionError::NotAwaitingHuman`] if the session is not paused at an interrupt,
    /// and [`GraphSessionError::SessionOver`] once the run is over.
    pub fn resume_from_interrupt(
        &mut self,
        decision: Option<S::Update>,
    ) -> Result<GraphTurn, GraphSessionError> {
        let paused = match &self.phase {
            Phase::AwaitHuman(nodes) => nodes.clone(),
            Phase::Run => return Err(GraphSessionError::NotAwaitingHuman),
            Phase::Over => return Err(GraphSessionError::SessionOver),
        };
        if let Some(update) = decision {
            self.state.apply(update);
        }
        self.interrupt_cleared = true;
        self.phase = Phase::Run;
        self.emit(
            "__graph__",
            NodeRecordKind::Note,
            Some(&format!(
                "resumed from interrupt before: {}",
                paused.join(", ")
            )),
            None,
        );
        Ok(self.compute_run_turn())
    }

    /// Bounds-check the current frontier and produce the next turn (or an honest stop /
    /// finish / interrupt). Sets the phase accordingly.
    fn compute_run_turn(&mut self) -> GraphTurn {
        // An empty frontier means all work is done, finish BEFORE the wall-clock check, so a
        // run that completes exactly as the clock crosses the ceiling reports `Finished`, not
        // a spurious `Stopped(WallClockExceeded)`.
        if self.frontier.is_empty() {
            return self.finish();
        }
        if self.elapsed() >= self.bounds.wall_clock {
            return self.stop(GraphStopReason::WallClockExceeded);
        }
        if self.super_step >= self.bounds.max_super_steps {
            return self.stop(GraphStopReason::SuperStepsExhausted);
        }
        if self.frontier.len() > self.bounds.max_frontier {
            return self.stop(GraphStopReason::FrontierTooWide);
        }
        // Aggregate spend, checked BETWEEN super-steps like every other graph ceiling: a
        // node already in flight is allowed to finish and be recorded, so the trail never
        // shows a node that ran without a record. The overshoot is bounded by one
        // super-step's worth of nodes, each of which is itself bounded by its own session.
        if self.usage.total_tokens() >= self.bounds.max_total_tokens {
            return self.stop(GraphStopReason::TokenBudgetExhausted);
        }
        if self.usage.cost_micros >= self.bounds.max_cost_micros {
            return self.stop(GraphStopReason::CostBudgetExhausted);
        }
        for node in &self.frontier {
            // Saturating: `visits` is restored from a Deserialize checkpoint, and unlike
            // `super_step`, compared before its increment, this one increments FIRST, so a
            // restored u32::MAX reaches the arithmetic. Wrapping here would produce 0, which
            // is not greater than any ceiling, silently retiring the visit cap for that node.
            let prospective = self
                .visits
                .get(node)
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            if prospective > self.bounds.max_node_visits {
                return self.stop(GraphStopReason::NodeVisitCapReached);
            }
        }
        if !self.interrupt_cleared {
            let flagged: Vec<String> = self
                .frontier
                .iter()
                .filter(|n| self.graph.is_interrupt_before(n))
                .cloned()
                .collect();
            if !flagged.is_empty() {
                self.emit(
                    "__graph__",
                    NodeRecordKind::Interrupted,
                    Some(&format!("paused for human before: {}", flagged.join(", "))),
                    None,
                );
                self.phase = Phase::AwaitHuman(flagged.clone());
                return GraphTurn::Interrupted(flagged);
            }
        }
        GraphTurn::RunNodes(self.frontier.clone())
    }

    fn finish(&mut self) -> GraphTurn {
        self.emit(
            "__graph__",
            NodeRecordKind::Note,
            Some(&format!("graph finished at super-step {}", self.super_step)),
            None,
        );
        self.phase = Phase::Over;
        GraphTurn::Finished
    }

    fn stop(&mut self, reason: GraphStopReason) -> GraphTurn {
        self.emit(
            "__graph__",
            NodeRecordKind::Note,
            Some(&format!("graph stopped: {reason}")),
            None,
        );
        self.phase = Phase::Over;
        self.stopped = Some(reason);
        GraphTurn::Stopped(reason)
    }

    fn emit(
        &mut self,
        node: &str,
        kind: NodeRecordKind,
        note: Option<&str>,
        duration: Option<Duration>,
    ) {
        self.seq = self.seq.saturating_add(1);
        self.records.push(NodeRecord {
            seq: self.seq,
            super_step: self.super_step,
            node: node.to_string(),
            kind,
            note: note.map(str::to_string),
            duration,
            // Unset in the kernel by construction: the session has no `Caller` and no clock.
            // `GraphRunner` stamps these on the way to the sink.
            run_id: None,
            realm: None,
            principal: None,
            recorded_at_ms: None,
            scope: None,
        });
    }
}

impl<'g, S> GraphSession<'g, S>
where
    S: GraphState + Serialize + DeserializeOwned,
{
    /// Capture a pause point. The session stays usable; the checkpoint is a snapshot
    /// (state + position), replayable under a freshly supplied graph.
    pub fn checkpoint(&self) -> GraphCheckpoint<S> {
        GraphCheckpoint {
            state: self.state.clone(),
            frontier: self.frontier.clone(),
            super_step: self.super_step,
            visits: self.visits.clone(),
            phase: self.phase.clone(),
            interrupt_cleared: self.interrupt_cleared,
            stopped: self.stopped,
            seq: self.seq,
            consumed: self.elapsed(),
            pending_records: self.records.clone(),
            usage: self.usage,
        }
    }

    /// Resume from a checkpoint under a freshly supplied `graph` and `bounds`. Consumed wall
    /// clock continues from the checkpoint, pausing never launders the budget.
    pub fn resume(
        graph: &'g Graph<S>,
        bounds: GraphBounds,
        checkpoint: GraphCheckpoint<S>,
    ) -> Self {
        Self {
            graph,
            bounds,
            state: checkpoint.state,
            frontier: checkpoint.frontier,
            super_step: checkpoint.super_step,
            visits: checkpoint.visits,
            phase: checkpoint.phase,
            interrupt_cleared: checkpoint.interrupt_cleared,
            stopped: checkpoint.stopped,
            seq: checkpoint.seq,
            consumed: checkpoint.consumed,
            segment_started: Instant::now(),
            records: checkpoint.pending_records,
            // Restored for exactly the reason `consumed` is: pausing must not launder the
            // budget. A resume that reset spend to zero would let a graph loop through
            // checkpoints and spend without limit while every ceiling read as untouched.
            usage: checkpoint.usage,
            #[cfg(feature = "tracing")]
            warned_inert_cost_ceiling: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::node::{FnNode, Node};

    /// Block until the process clock has measurably advanced.
    ///
    /// **Load-bearing. Deleting this makes the overflow tests below vacuous rather than
    /// merely weaker**, so it is worth the paragraph.
    ///
    /// Those tests prove that a `consumed` of `Duration::MAX`, which arrives from a
    /// deserialized checkpoint, so it is whatever a file says, cannot panic the host on
    /// resume. The guard is a `saturating_add`. But `Duration::MAX + Duration::ZERO` does
    /// **not** overflow, and `Instant::elapsed()` returns exactly `ZERO` when the clock has
    /// not ticked since the session was resumed. Without a guaranteed non-zero segment the
    /// test therefore passes whether the guard is present or absent.
    ///
    /// This is not theoretical. `scripts/prove-guarantees.py` removed the `saturating_add`
    /// and ran the identical command five times against the identical broken source: exit
    /// 101, 101, 0, 0, 101. A test that detects a crash-the-host defect three times in five
    /// is not a test, and on a coarser clock it would be zero in five.
    ///
    /// Spin rather than sleep: no arbitrary duration to justify, and it costs sub-microseconds
    /// on any platform whose `Instant` is monotonic, which every platform this crate supports
    /// is, and which the wall-clock bounds already depend on.
    fn wait_for_the_clock_to_advance() {
        let start = Instant::now();
        while start.elapsed() == Duration::ZERO {
            std::hint::spin_loop();
        }
    }

    // A minimal state: a list of node names that "ran", plus a routing signal.
    #[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
    struct Trace {
        visited: Vec<String>,
        approved: bool,
    }
    impl GraphState for Trace {
        type Update = String;
        fn apply(&mut self, update: String) {
            self.visited.push(update);
        }
    }

    fn trace() -> Trace {
        Trace {
            visited: Vec::new(),
            approved: false,
        }
    }

    // A no-op node used only to satisfy graph construction; the session tests feed updates
    // directly rather than running node bodies.
    fn node(name: &'static str) -> impl Node<Trace> {
        FnNode::new(name, move |_s: Trace| {
            std::future::ready(Ok(name.to_string()))
        })
    }

    fn out(name: &str) -> NodeOutcome<Trace> {
        NodeOutcome {
            node: name.to_string(),
            update: name.to_string(),
            duration: None,
        }
    }

    #[test]
    fn a_driver_can_give_up_a_graph_run_and_have_the_trail_say_so() {
        // `AgenticSession` has had `stop_now` and `remaining_wall_clock` since it shipped -
        // ask how long you have, bound your own IO, report the elapse so the stop lands in
        // the trail. The graph had NEITHER, which matters most for exactly the drivers this
        // kernel exists to enable: `GraphRunner` bounds each node with that node's own
        // `timeout`, so it never needed them, and a consumer driving the graph by hand had no
        // way to say a run was given up. The run simply stopped existing and the trail's last
        // word was whatever the previous super-step wrote.
        let graph = linear_graph();
        let mut s = GraphSession::new(
            &graph,
            GraphBounds::default().with_wall_clock(Duration::from_secs(60)),
            trace(),
        );
        assert!(
            s.remaining_wall_clock() <= Duration::from_secs(60)
                && s.remaining_wall_clock() > Duration::from_secs(50),
            "a driver can ask how much budget is left: {:?}",
            s.remaining_wall_clock()
        );

        let turn = s.start();
        assert!(matches!(turn, GraphTurn::RunNodes(_)), "{turn:?}");

        // The driver gives up with `a` in flight.
        let turn = s.stop_now(GraphStopReason::WallClockExceeded);
        assert!(
            matches!(turn, GraphTurn::Stopped(GraphStopReason::WallClockExceeded)),
            "{turn:?}"
        );

        let records = s.drain_records();
        let note = records
            .iter()
            .filter(|r| r.kind == NodeRecordKind::Note)
            .find_map(|r| r.note.clone())
            .expect("the abandonment must be recorded");
        assert!(note.contains("`a`"), "it names what was in flight: {note}");
        assert!(
            note.contains("not knowable"),
            "and does not claim those nodes did nothing - the driver held them and may have \
             completed some. Same reading the at-most-once ledger takes of a timed-out call: \
             {note}"
        );

        // A run already over keeps its original reason and emits nothing more.
        let before = s.drain_records().len();
        let turn = s.stop_now(GraphStopReason::FrontierTooWide);
        assert!(
            matches!(turn, GraphTurn::Stopped(GraphStopReason::WallClockExceeded)),
            "the first reason stands: {turn:?}"
        );
        assert_eq!(
            s.drain_records().len(),
            before,
            "and nothing new is written"
        );
    }

    #[test]
    fn a_supervisor_cancelling_a_workflow_is_not_recorded_as_an_exhaustion() {
        // The graph twin. This enum's own doc promises "always honest, never a fabricated
        // result", and a driver giving the run up had to choose between six ceilings it had
        // not reached. The note beside it could say what happened; the REASON - the field a
        // consumer branches on and a dashboard groups by - could not.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        let turn = s.stop_now(GraphStopReason::Cancelled);
        assert!(
            matches!(turn, GraphTurn::Stopped(GraphStopReason::Cancelled)),
            "{turn:?}"
        );
        assert!(
            !GraphStopReason::Cancelled.is_budget(),
            "a decision is not a spend ceiling"
        );
        let records = s.drain_records();
        assert!(
            records.iter().any(|r| r.kind == NodeRecordKind::Note),
            "the give-up is in the trail: {records:?}"
        );
    }

    #[test]
    fn a_graph_driver_can_record_a_fact_the_kernel_cannot_see() {
        // The graph twin of `AgenticSession::record_note`. A graph driver could say a node
        // ran or failed and nothing else, so a fact only the driver knows - a supervisor
        // cancelling the workflow, an approval revoked between super-steps - had nowhere to
        // go.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        s.record_note("the on-call revoked the approval between super-steps");

        let records = s.drain_records();
        let note = records
            .iter()
            .find(|r| r.node == "__graph__" && r.kind == NodeRecordKind::Note)
            .and_then(|r| r.note.clone())
            .expect("a driver note must be recorded against the run, not a node");
        assert!(note.contains("revoked"));

        // It does not advance the run: the frontier is untouched.
        let turn = s.start();
        assert!(matches!(turn, GraphTurn::RunNodes(_)), "{turn:?}");
    }

    #[test]
    fn a_graph_owned_price_list_gates_a_workflow_of_unpriced_nodes() {
        use crate::bounds::{Pricing, PricingTable};

        // The cost ceiling bound nothing unless EVERY node had been handed a table of its
        // own: an unpriced node reports `cost_micros: 0`, so a workflow could run straight
        // past a ceiling that looked set. Composing third-party nodes made that the normal
        // case, not the careless one, you cannot reach inside someone else's node to price
        // it, and forgetting one did not fail, it just stopped counting that node.
        let unpriced = Usage {
            prompt_tokens: 10_000,
            completion_tokens: 10_000,
            cost_micros: 0,
            ..Usage::default()
        };

        let bounds = GraphBounds::default().with_max_cost_micros(1_000);
        assert!(
            !bounds.cost_ceiling_is_enforceable(),
            "with no table the graph prices nothing, and says so"
        );
        let graph = linear_graph();
        let mut session = GraphSession::new(&graph, bounds, trace());
        session.accrue_usage(&unpriced);
        assert_eq!(
            session.usage().cost_micros,
            0,
            "unchanged behaviour when the graph does not price: the nodes' figures are it"
        );

        // The same unpriced node under a graph-owned table: 20k tokens at 1_000 micros/1k.
        let bounds = GraphBounds::default()
            .with_max_cost_micros(1_000)
            .with_pricing(PricingTable::flat(Pricing::per_1k(1_000, 1_000)));
        assert!(bounds.cost_ceiling_is_enforceable());
        let graph = linear_graph();
        let mut session = GraphSession::new(&graph, bounds, trace());
        session.accrue_usage(&unpriced);
        assert_eq!(
            session.usage().cost_micros,
            20_000,
            "the graph priced the tokens the node reported but did not charge for"
        );
    }

    /// The graph twin of `the_inert_cost_ceiling_warning_fires_only_when_a_consumer_set_one`.
    ///
    /// `GraphBounds::cost_ceiling_is_enforceable` existed, was documented, had unit tests,
    /// and **nothing in the runtime ever called it**. The kernel warned about an unfireable
    /// cost ceiling; the graph, where the same misconfiguration is harder to notice because
    /// `accrue_usage` silently trusts a node's own figure, said nothing at all.
    ///
    /// The graph cannot ask the kernel's question. At construction it does not yet know
    /// whether the nodes price themselves, so "no table attached" is not evidence of
    /// anything. What it *can* do is observe: once real tokens have been reported and the
    /// accrued cost is still zero, nothing on either side priced them, and the ceiling is
    /// provably inert for this run. The four silent cases below are the point of the test,
    /// each one would fire under a warning written a little too eagerly.
    #[cfg(feature = "tracing")]
    #[test]
    fn the_graph_inert_cost_ceiling_warning_is_an_observation_not_a_guess() {
        use crate::bounds::{Pricing, PricingTable};
        use crate::warning_capture::warnings_during;

        fn warnings_for(bounds: GraphBounds, reported: &[Usage]) -> Vec<String> {
            let graph = linear_graph();
            warnings_during(|| {
                let mut session = GraphSession::new(&graph, bounds, trace());
                for usage in reported {
                    session.accrue_usage(usage);
                }
            })
        }

        let unpriced = Usage {
            prompt_tokens: 10_000,
            completion_tokens: 10_000,
            cost_micros: 0,
            ..Usage::default()
        };

        // Fires: a ceiling somebody deliberately set, real traffic, and nothing priced it.
        let inert = warnings_for(
            GraphBounds::default().with_max_cost_micros(1_000),
            std::slice::from_ref(&unpriced),
        );
        assert_eq!(
            inert.len(),
            1,
            "a graph cost ceiling proven unfireable by real traffic must say so: {inert:?}"
        );
        assert!(
            inert[0].contains("can never fire"),
            "the warning names the problem: {}",
            inert[0]
        );

        // Said once per run, not once per super-step: a warning repeated every accrual is
        // one a consumer filters out, which is the same as not having it.
        let repeated = warnings_for(
            GraphBounds::default().with_max_cost_micros(1_000),
            &[unpriced, unpriced, unpriced],
        );
        assert_eq!(repeated.len(), 1, "latched, not repeated: {repeated:?}");

        // Silent: nothing has run yet. A ceiling that has not been tested by traffic is not
        // evidence of anything, and warning here would fire on every graph ever built.
        assert!(
            warnings_for(GraphBounds::default().with_max_cost_micros(1_000), &[]).is_empty(),
            "an untested ceiling is not an inert one"
        );

        // Silent, and the clause an empty run cannot prove: a node that makes no model call
        // reports an empty `Usage`, `accrue_usage` runs, and every figure it moves is zero.
        // That is a graph doing pure logic, not a graph whose ceiling is broken. Passing no
        // usage at all above never reaches this line, so without this case the
        // `total_tokens() > 0` guard could be deleted and nothing would fail.
        assert!(
            warnings_for(
                GraphBounds::default().with_max_cost_micros(1_000),
                &[Usage::default()],
            )
            .is_empty(),
            "a node that made no model call is not evidence that a ceiling is inert"
        );

        // Silent: the shipped posture. Default ceiling, no table, not a mistake.
        assert!(
            warnings_for(GraphBounds::default(), &[unpriced]).is_empty(),
            "the default ceiling over an unpriced graph is the shipped posture, not a warning"
        );

        // Silent: the graph prices the tokens itself, so the ceiling can fire.
        assert!(
            warnings_for(
                GraphBounds::default()
                    .with_max_cost_micros(1_000)
                    .with_pricing(PricingTable::flat(Pricing::per_1k(1_000, 1_000))),
                std::slice::from_ref(&unpriced),
            )
            .is_empty(),
            "a priced graph's ceiling is enforceable"
        );

        // Silent, and the case that makes the whole condition honest: no graph table, but
        // the NODES price themselves. `cost_ceiling_is_enforceable()` is false here and the
        // kernel's construction-time question would have warned, wrongly, because this
        // ceiling fires perfectly well. Only the observed cost distinguishes them.
        let priced_node = Usage {
            cost_micros: 42,
            ..unpriced
        };
        let bounds = GraphBounds::default().with_max_cost_micros(1_000);
        assert!(
            !bounds.cost_ceiling_is_enforceable(),
            "the predicate alone cannot tell this case from the inert one"
        );
        assert!(
            warnings_for(bounds, &[priced_node]).is_empty(),
            "a graph whose nodes price themselves must not be told its ceiling is inert"
        );
    }

    #[test]
    fn one_owner_per_number_a_priced_node_under_a_priced_graph_is_not_charged_twice() {
        use crate::bounds::{Pricing, PricingTable};

        // The tempting rule is "price it only if the node reported zero". It is wrong in
        // both directions: it double-charges nothing here, but it silently re-prices a node
        // whose model genuinely IS free, and silently trusts a node whose own table was
        // misconfigured to zero. So a graph-owned table REPLACES rather than supplements.
        let priced_node = Usage {
            prompt_tokens: 1_000,
            completion_tokens: 1_000,
            cost_micros: 999_999,
            ..Usage::default()
        };
        let bounds =
            GraphBounds::default().with_pricing(PricingTable::flat(Pricing::per_1k(1_000, 1_000)));
        let graph = linear_graph();
        let mut session = GraphSession::new(&graph, bounds, trace());
        session.accrue_usage(&priced_node);
        assert_eq!(
            session.usage().cost_micros,
            2_000,
            "the graph's own figure, not the sum of both, and not the node's"
        );

        // A node whose model is genuinely free, under a graph that does not price: still
        // free. Nothing invents a cost for it.
        let free_node = Usage {
            prompt_tokens: 1_000,
            completion_tokens: 1_000,
            cost_micros: 0,
            ..Usage::default()
        };
        let graph = linear_graph();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), trace());
        session.accrue_usage(&free_node);
        assert_eq!(session.usage().cost_micros, 0);
    }

    #[test]
    fn a_graph_priced_run_stops_on_its_cost_ceiling() {
        use crate::bounds::{Pricing, PricingTable};

        // The accrual above is only half of it: the figure has to reach the gate. This is
        // the "a guard proven present but never applied" shape, `accrue_usage` could be
        // perfect while nothing compared the total to the ceiling.
        // A self-loop, so the run only ends when a ceiling stops it.
        let graph = Graph::builder()
            .node(node("a"))
            .entry("a")
            .edge("a", "a")
            .build()
            .expect("builds");
        let bounds = GraphBounds::default()
            .with_max_cost_micros(5_000)
            .with_pricing(PricingTable::flat(Pricing::per_1k(1_000, 1_000)));
        let mut session = GraphSession::new(&graph, bounds, trace());
        let mut turn = session.start();
        let spend = Usage {
            prompt_tokens: 3_000,
            completion_tokens: 3_000,
            ..Usage::default()
        };
        for _ in 0..5 {
            let GraphTurn::RunNodes(nodes) = turn else {
                break;
            };
            session.accrue_usage(&spend);
            turn = session
                .feed_node_results(nodes.iter().map(|n| out(n)).collect())
                .expect("feeds");
        }
        assert!(
            matches!(
                turn,
                GraphTurn::Stopped(GraphStopReason::CostBudgetExhausted)
            ),
            "a graph-priced run must stop on its own ceiling, got {turn:?}"
        );
    }

    #[test]
    fn a_linear_graph_runs_each_node_once_then_finishes() {
        let graph = Graph::builder()
            .node(node("a"))
            .node(node("b"))
            .entry("a")
            .edge("a", "b")
            .edge("b", END)
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        assert_eq!(s.start(), GraphTurn::RunNodes(vec!["a".into()]));
        assert_eq!(
            s.feed_node_results(vec![out("a")]).unwrap(),
            GraphTurn::RunNodes(vec!["b".into()])
        );
        assert_eq!(
            s.feed_node_results(vec![out("b")]).unwrap(),
            GraphTurn::Finished
        );
        assert_eq!(s.state().visited, vec!["a", "b"]);
    }

    #[test]
    fn a_conditional_edge_routes_on_state() {
        let graph = Graph::builder()
            .node(node("start"))
            .node(node("yes"))
            .node(node("no"))
            .entry("start")
            .conditional("start", |s: &Trace| {
                vec![if s.approved { "yes" } else { "no" }.to_string()]
            })
            .edge("yes", END)
            .edge("no", END)
            .build()
            .unwrap();
        // approved stays false → routes to "no".
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        let turn = s.feed_node_results(vec![out("start")]).unwrap();
        assert_eq!(turn, GraphTurn::RunNodes(vec!["no".into()]));
    }

    #[test]
    fn fan_out_then_join_runs_the_join_once() {
        // start → {left, right} → join → END
        let graph = Graph::builder()
            .node(node("start"))
            .node(node("left"))
            .node(node("right"))
            .node(node("join"))
            .entry("start")
            .fan_out("start", ["left", "right"])
            .edge("left", "join")
            .edge("right", "join")
            .edge("join", END)
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        // start → fan-out frontier {left, right} (sorted).
        let turn = s.feed_node_results(vec![out("start")]).unwrap();
        assert_eq!(
            turn,
            GraphTurn::RunNodes(vec!["left".into(), "right".into()])
        );
        // both route to join → the join appears ONCE (fan-in).
        let turn = s
            .feed_node_results(vec![out("left"), out("right")])
            .unwrap();
        assert_eq!(turn, GraphTurn::RunNodes(vec!["join".into()]));
        let turn = s.feed_node_results(vec![out("join")]).unwrap();
        assert_eq!(turn, GraphTurn::Finished);
    }

    #[test]
    fn an_unequal_length_fan_in_runs_the_join_once_with_complete_state() {
        // start → {short, long1};  short → join;  long1 → long2 → join;  join → END.
        // The short and long branches reach `join` at DIFFERENT super-steps, without the
        // join barrier, `join` would run twice (once on partial state).
        let graph = Graph::builder()
            .node(node("start"))
            .node(node("short"))
            .node(node("long1"))
            .node(node("long2"))
            .node(node("join"))
            .entry("start")
            .fan_out("start", ["short", "long1"])
            .edge("short", "join")
            .edge("long1", "long2")
            .edge("long2", "join")
            .edge("join", END)
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        let turn = s.feed_node_results(vec![out("start")]).unwrap();
        assert_eq!(
            turn,
            GraphTurn::RunNodes(vec!["long1".into(), "short".into()])
        );
        // short→join and long1→long2 : `join` is deferred behind long2 (long2→join), so only
        // long2 runs this super-step.
        let turn = s
            .feed_node_results(vec![out("long1"), out("short")])
            .unwrap();
        assert_eq!(turn, GraphTurn::RunNodes(vec!["long2".into()]));
        // long2→join : now join runs, exactly once, with both branches' state applied.
        let turn = s.feed_node_results(vec![out("long2")]).unwrap();
        assert_eq!(turn, GraphTurn::RunNodes(vec!["join".into()]));
        let turn = s.feed_node_results(vec![out("join")]).unwrap();
        assert_eq!(turn, GraphTurn::Finished);
        // `join` was recorded exactly once across the whole run.
        let joins = s
            .drain_records()
            .iter()
            .filter(|r| r.node == "join" && r.kind == NodeRecordKind::Ran)
            .count();
        assert_eq!(joins, 1);
    }

    #[test]
    fn a_cycle_is_bounded_and_stops_honestly() {
        // loop: a → a forever; the visit cap stops it.
        let graph = Graph::builder()
            .node(node("a"))
            .entry("a")
            .edge("a", "a")
            .build()
            .unwrap();
        let bounds = GraphBounds {
            max_node_visits: 3,
            ..GraphBounds::default()
        };
        let mut s = GraphSession::new(&graph, bounds, trace());
        s.start();
        s.feed_node_results(vec![out("a")]).unwrap(); // visit 1
        s.feed_node_results(vec![out("a")]).unwrap(); // visit 2
        let turn = s.feed_node_results(vec![out("a")]).unwrap(); // visit 3 → next would be 4 > cap
        assert_eq!(
            turn,
            GraphTurn::Stopped(GraphStopReason::NodeVisitCapReached)
        );
    }

    /// Three of the graph's four ceilings had nothing that made them fire, and all four of
    /// their builders were unreachable from the suite. Found by
    /// `scripts/coverage-split.py`, which is what that script is for.
    ///
    /// The visit cap is driven by `a_cycle_is_bounded_and_stops_honestly`, through a struct
    /// literal, so `with_max_node_visits` itself was never called. The other three were
    /// worse: `SuperStepsExhausted`, `FrontierTooWide` and the aggregate
    /// `TokenBudgetExhausted` were raised by code no test reached. `FrontierTooWide` appeared
    /// in the suite exactly once, as an argument to `stop_now`, which proves the reason
    /// RENDERS and says nothing about whether anything raises it.
    ///
    /// So each case sets its ceiling THROUGH THE BUILDER and then drives the session until
    /// that ceiling stops the run. Both halves in one assertion, which is the point: a
    /// builder that assigned to a neighbouring field would leave every existing test green,
    /// and here the run would stop for a different reason, or not at all, since every
    /// default is far looser than the values below.
    #[test]
    fn each_graph_ceiling_is_set_by_its_builder_and_fires_from_its_own_field() {
        // ---- super-steps: the coarse cycle bound. Default 50, so 1 can only come from the
        // builder.
        let graph = linear_graph();
        let mut s = GraphSession::new(
            &graph,
            GraphBounds::default().with_max_super_steps(1),
            trace(),
        );
        assert_eq!(s.start(), GraphTurn::RunNodes(vec!["a".to_string()]));
        assert_eq!(
            s.feed_node_results(vec![out("a")]).unwrap(),
            GraphTurn::Stopped(GraphStopReason::SuperStepsExhausted),
            "the second super-step must be refused by the ceiling the builder set"
        );

        // ---- frontier width: the fan-out cap. Default 32, and `fan` puts two nodes in the
        // frontier at once.
        let graph = Graph::builder()
            .node(node("fan"))
            .node(node("left"))
            .node(node("right"))
            .entry("fan")
            .fan_out("fan", ["left", "right"])
            .edge("left", END)
            .edge("right", END)
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default().with_max_frontier(1), trace());
        assert_eq!(s.start(), GraphTurn::RunNodes(vec!["fan".to_string()]));
        assert_eq!(
            s.feed_node_results(vec![out("fan")]).unwrap(),
            GraphTurn::Stopped(GraphStopReason::FrontierTooWide),
            "a fan-out of two past a width of one must refuse rather than schedule both"
        );

        // ---- aggregate tokens: the ceiling that spans nodes. Default a million.
        let graph = linear_graph();
        let mut s = GraphSession::new(
            &graph,
            GraphBounds::default().with_max_total_tokens(100),
            trace(),
        );
        s.start();
        s.accrue_usage(&Usage {
            prompt_tokens: 60,
            completion_tokens: 40,
            ..Usage::default()
        });
        assert_eq!(
            s.feed_node_results(vec![out("a")]).unwrap(),
            GraphTurn::Stopped(GraphStopReason::TokenBudgetExhausted),
            "a hundred tokens spent against a hundred-token workflow must stop the workflow"
        );

        // ---- node visits: the fine cycle bound. Default 25, and `a` loops to itself.
        let graph = Graph::builder()
            .node(node("a"))
            .entry("a")
            .edge("a", "a")
            .build()
            .unwrap();
        let mut s = GraphSession::new(
            &graph,
            GraphBounds::default().with_max_node_visits(1),
            trace(),
        );
        s.start();
        assert_eq!(
            s.feed_node_results(vec![out("a")]).unwrap(),
            GraphTurn::Stopped(GraphStopReason::NodeVisitCapReached),
            "a second visit past a cap of one must stop the run"
        );
    }

    #[test]
    fn a_run_given_up_while_a_human_holds_it_says_nothing_ran() {
        // `stop_now` reads its pending set from the PHASE, and the interrupt arm was the one
        // no test reached. The first version of this test could not have told the two arms
        // apart: with a single gated entry node the frontier and the paused set are the same
        // list, so swapping them changes nothing observable.
        //
        // A fan-out with ONE gated branch separates them - the frontier holds both nodes, the
        // phase holds only the flagged one - and that is what showed the interrupt arm was
        // borrowing the other arm's meaning. `interrupt_before` holds the pause AHEAD of the
        // node, so at an interrupt nothing ran; the in-flight wording would have told an
        // auditor to treat a gated effectful node as possibly done, which is a false alarm
        // about the one kind of node a workflow gates because it is dangerous.
        let graph = Graph::builder()
            .node(node("fan"))
            .node(node("approve"))
            .node(node("scan"))
            .entry("fan")
            .fan_out("fan", ["approve", "scan"])
            .edge("approve", END)
            .edge("scan", END)
            .interrupt_before("approve")
            .build()
            .expect("the gated fan-out is valid");

        let mut session = GraphSession::new(&graph, GraphBounds::default(), trace());
        assert_eq!(
            session.start(),
            GraphTurn::RunNodes(vec!["fan".to_string()])
        );
        assert_eq!(
            session.feed_node_results(vec![out("fan")]).unwrap(),
            GraphTurn::Interrupted(vec!["approve".to_string()]),
            "only the flagged node is what the human is asked about"
        );

        // The human never came back.
        assert_eq!(
            session.stop_now(GraphStopReason::WallClockExceeded),
            GraphTurn::Stopped(GraphStopReason::WallClockExceeded)
        );

        let note = session
            .drain_records()
            .into_iter()
            .filter_map(|record| record.note)
            .find(|note| note.contains("given up"))
            .expect("a driver giving up must say so in the durable trail");
        assert!(
            note.contains("`approve`") && !note.contains("`scan`"),
            "the note names what the human was holding, not the whole frontier: {note}"
        );
        assert!(
            note.contains("None of them ran"),
            "and it must say nothing ran - that is what `interrupt_before` guarantees: {note}"
        );
        assert!(
            !note.contains("possibly done") && !note.contains("not knowable"),
            "the in-flight wording is a false alarm here, about exactly the kind of node a \
             workflow gates because it is dangerous: {note}"
        );
    }

    #[test]
    fn an_interrupt_pauses_before_the_node_and_resumes() {
        let graph = Graph::builder()
            .node(node("act"))
            .entry("act")
            .edge("act", END)
            .interrupt_before("act")
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        // Paused BEFORE act runs.
        assert_eq!(s.start(), GraphTurn::Interrupted(vec!["act".into()]));
        // A human approves (applies an update), then act runs.
        let turn = s.resume_from_interrupt(Some("approved".into())).unwrap();
        assert_eq!(turn, GraphTurn::RunNodes(vec!["act".into()]));
        assert_eq!(s.state().visited, vec!["approved"]);
        let turn = s.feed_node_results(vec![out("act")]).unwrap();
        assert_eq!(turn, GraphTurn::Finished);
    }

    #[test]
    fn a_checkpoint_round_trips_and_resumes_mid_run() {
        let graph = Graph::builder()
            .node(node("a"))
            .node(node("b"))
            .entry("a")
            .edge("a", "b")
            .edge("b", END)
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        s.feed_node_results(vec![out("a")]).unwrap(); // now frontier = [b]

        let json = serde_json::to_string(&s.checkpoint()).unwrap();
        let restored: GraphCheckpoint<Trace> = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.state.visited, vec!["a"]);

        let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
        assert_eq!(resumed.start(), GraphTurn::RunNodes(vec!["b".into()]));
        let turn = resumed.feed_node_results(vec![out("b")]).unwrap();
        assert_eq!(turn, GraphTurn::Finished);
        assert_eq!(resumed.state().visited, vec!["a", "b"]);
    }

    #[test]
    fn feeding_when_not_awaiting_is_a_typed_error() {
        let graph = Graph::builder()
            .node(node("a"))
            .entry("a")
            .edge("a", END)
            .interrupt_before("a")
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        assert!(matches!(s.start(), GraphTurn::Interrupted(_)));
        // While paused for a human, feeding node results is misuse.
        assert!(matches!(
            s.feed_node_results(vec![out("a")]),
            Err(GraphSessionError::NotAwaitingResults)
        ));
    }

    fn linear_graph() -> Graph<Trace> {
        Graph::builder()
            .node(node("a"))
            .node(node("b"))
            .entry("a")
            .edge("a", "b")
            .edge("b", END)
            .build()
            .unwrap()
    }

    #[test]
    fn every_stop_reason_renders_a_distinct_operator_readable_message() {
        // The stop reason is what an operator reads to decide whether to raise a budget, fix
        // a cycle, or split a fan-out. Two reasons that read the same would send them the
        // wrong way, so each message is pinned and all of them must differ.
        //
        // "All four" is what this said while the enum had six: the two aggregate-spend
        // reasons arrived with `GraphBounds`' token and cost ceilings and no one came back
        // here. The twin table in `bounds.rs` was one short at the same time. A table that
        // lists a subset passes every assertion it makes, so the exhaustive match at the end
        // is what stops the next one - a new variant will not compile until it is listed.
        let all = [
            (
                GraphStopReason::SuperStepsExhausted,
                "super-step budget exhausted",
            ),
            (
                GraphStopReason::NodeVisitCapReached,
                "node visit cap reached",
            ),
            (
                GraphStopReason::FrontierTooWide,
                "frontier exceeded the fan-out width cap",
            ),
            (GraphStopReason::WallClockExceeded, "wall clock exceeded"),
            (
                GraphStopReason::TokenBudgetExhausted,
                "token budget exhausted",
            ),
            (
                GraphStopReason::CostBudgetExhausted,
                "cost budget exhausted",
            ),
            (GraphStopReason::Cancelled, "given up by its driver"),
        ];
        for (reason, expected) in all {
            assert_eq!(reason.to_string(), expected);
            // The WIRE TOKEN, pinned here rather than only in `tests/`: that is an external
            // crate and cannot match a `#[non_exhaustive]` enum without a wildcard, so its
            // token table can go stale and still pass - and had, at four of seven. Here a
            // new variant cannot compile until it is added to this table.
            assert_eq!(
                serde_json::to_value(reason).unwrap(),
                serde_json::json!(format!("{reason:?}")),
                "the wire token consumers branch on changed"
            );
            // Every variant survives a serde round trip: a GraphCheckpoint carries one, and
            // STABILITY.md promises a checkpoint written today resumes tomorrow.
            let json = serde_json::to_string(&reason).unwrap();
            assert_eq!(
                serde_json::from_str::<GraphStopReason>(&json).unwrap(),
                reason
            );
        }
        // Spend or shape - the question a consumer routes on. `Cancelled` is neither a
        // ceiling nor a shape, and answering `true` for it would send an operator to raise a
        // budget that was never spent.
        assert!(GraphStopReason::TokenBudgetExhausted.is_budget());
        assert!(GraphStopReason::CostBudgetExhausted.is_budget());
        assert!(!GraphStopReason::Cancelled.is_budget());
        assert!(!GraphStopReason::SuperStepsExhausted.is_budget());
        let distinct: BTreeSet<String> = all.iter().map(|(r, _)| r.to_string()).collect();
        assert_eq!(distinct.len(), all.len());

        // Exhaustive by construction - see the note above.
        for (reason, _) in all {
            match reason {
                GraphStopReason::Cancelled
                | GraphStopReason::SuperStepsExhausted
                | GraphStopReason::NodeVisitCapReached
                | GraphStopReason::FrontierTooWide
                | GraphStopReason::WallClockExceeded
                | GraphStopReason::TokenBudgetExhausted
                | GraphStopReason::CostBudgetExhausted => {}
            }
        }
    }

    #[test]
    fn a_spent_wall_clock_stops_the_run_before_any_node_runs() {
        // The wall clock is checked before the frontier is handed out, so an already-spent
        // budget never buys "one more" node run.
        let graph = linear_graph();
        let bounds = GraphBounds {
            wall_clock: Duration::ZERO,
            ..GraphBounds::default()
        };
        let mut s = GraphSession::new(&graph, bounds, trace());
        assert_eq!(
            s.start(),
            GraphTurn::Stopped(GraphStopReason::WallClockExceeded)
        );
        assert!(s.state().visited.is_empty());
        // The stop is on the durable record, with the reason spelled out for the reviewer.
        let records = s.drain_records();
        assert!(
            records.iter().any(|r| r.kind == NodeRecordKind::Note
                && r.note.as_deref() == Some("graph stopped: wall clock exceeded")),
            "expected a stop note, got {records:?}"
        );
        // The session is over: asking again returns the same honest stop, and does not
        // re-open the frontier or emit a second note.
        assert_eq!(
            s.start(),
            GraphTurn::Stopped(GraphStopReason::WallClockExceeded)
        );
        assert!(s.drain_records().is_empty());
    }

    #[test]
    fn a_graph_checkpoint_with_an_absurd_consumed_duration_stops_instead_of_panicking() {
        // `GraphCheckpoint` is `Deserialize`, so `consumed` is whatever a persisted file
        // says. `Duration + Duration` PANICS on overflow, so a corrupt or hostile
        // checkpoint took the host process down on resume.
        //
        // The single-run session was fixed first and this twin was missed, so the guarantee
        // held for one of the two resumable state machines while the CHANGELOG claimed it
        // absolutely. Both paths are now saturating and both are pinned by a test.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();

        let mut checkpoint = s.checkpoint();
        checkpoint.consumed = Duration::MAX;
        let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), checkpoint);
        // Without this the assertion below is satisfied by `Duration::MAX + ZERO`, which
        // does not overflow, so the test would pass with the guard removed.
        wait_for_the_clock_to_advance();
        assert_eq!(
            resumed.start(),
            GraphTurn::Stopped(GraphStopReason::WallClockExceeded)
        );
    }

    #[test]
    fn an_absurd_graph_checkpoint_survives_the_serde_round_trip_it_really_arrives_by() {
        // The realistic delivery path: JSON on disk, not a hand-set field.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();

        let mut checkpoint = s.checkpoint();
        checkpoint.consumed =
            serde_json::from_str(r#"{"secs":18446744073709551615,"nanos":999999999}"#)
                .expect("Duration::MAX is valid JSON for serde");
        let restored: GraphCheckpoint<Trace> =
            serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap();

        let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
        wait_for_the_clock_to_advance();
        assert_eq!(
            resumed.start(),
            GraphTurn::Stopped(GraphStopReason::WallClockExceeded)
        );
    }

    #[test]
    fn every_default_graph_bound_is_pinned_to_the_number_it_actually_is() {
        // The same gap as `Bounds::default()`: any of these could be multiplied by a
        // thousand with the suite staying green, because the tests that exercise the bounds
        // set their own. What a workflow is allowed to do when nobody chose was unmeasured.
        //
        // "All four" is what this said while the struct had seven fields. The gap it was
        // written to close reopened in the test itself, which is why the destructuring at the
        // end is not decoration.
        let bounds = GraphBounds::default();

        // Fifty super-steps and twenty-five visits to any one node: the two ceilings that
        // stop a cyclic graph from running forever. A router that oscillates between two
        // nodes hits the visit cap first, which is why it is the tighter of the pair.
        assert_eq!(bounds.max_super_steps, 50);
        assert_eq!(bounds.max_node_visits, 25);
        // Thirty-two nodes runnable in one super-step, the fan-out a conditional router can
        // produce before the run refuses rather than scheduling everything at once.
        assert_eq!(bounds.max_frontier, 32);
        // Ten minutes: longer than a session's two, because a workflow is many sessions.
        assert_eq!(bounds.wall_clock, Duration::from_secs(600));

        // The three the test did not pin, added when the graph gained aggregate spend and
        // never brought back here - which is the failure this test exists to prevent, in the
        // test itself. They are also the two that cost money: a million tokens and twenty
        // dollars across a whole workflow, when nobody chose.
        assert_eq!(bounds.max_total_tokens, 1_000_000);
        assert_eq!(bounds.max_cost_micros, 20_000_000);
        // And no price list by default, which is why `max_cost_micros` cannot fire until a
        // consumer supplies one - the pairing `cost_ceiling_is_enforceable` exists to warn
        // about.
        assert!(bounds.pricing.is_none());

        // Exhaustive by construction: a new field fails to compile HERE until it is pinned
        // above. Nothing else would say so - this test passed for a release while three of
        // seven fields went unmeasured, because a test that checks a subset checks it
        // perfectly.
        let GraphBounds {
            max_super_steps: _,
            max_node_visits: _,
            max_frontier: _,
            wall_clock: _,
            max_total_tokens: _,
            max_cost_micros: _,
            pricing: _,
        } = GraphBounds::default();
    }

    #[test]
    fn a_restored_visit_count_at_the_ceiling_cannot_overflow_the_visit_check() {
        // `visits` rides in a Deserialize checkpoint like `super_step` and `seq`, but its
        // guard has the opposite shape and that is what makes it reachable. `super_step` is
        // compared FIRST (`self.super_step >= max`), so a restored u32::MAX stops the run
        // before any increment. `visits` is INCREMENTED first:
        //
        //     let prospective = self.visits.get(node).copied().unwrap_or(0) + 1;
        //     if prospective > self.bounds.max_node_visits { ... }
        //
        //, so a restored u32::MAX overflows on the way to the comparison: panic in debug,
        // and in release it wraps to 0, which is NOT greater than any ceiling, so the
        // node-visit cap silently stops applying to that node for the rest of the run.
        //
        // Missed by the earlier saturating sweep because that searched for `+=`; this site
        // is a `+ 1` inside a let binding.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();

        let mut checkpoint = s.checkpoint();
        checkpoint.visits.insert("a".to_string(), u32::MAX);
        let restored: GraphCheckpoint<Trace> =
            serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap())
                .expect("round-trips the way a state file arrives");

        let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
        // The honest outcome: a node already past its ceiling stops the run. It must not
        // panic, and it must not wrap to zero and let the node run again unbounded.
        assert_eq!(
            resumed.start(),
            GraphTurn::Stopped(GraphStopReason::NodeVisitCapReached),
            "a saturated visit count must trip the cap, not wrap past it"
        );
    }

    #[test]
    fn an_absurd_graph_checkpoint_cannot_overflow_the_counters_it_restores() {
        // The same twin problem as `consumed`, one field across, and found by checking this
        // machine at the same time as `AgenticSession` rather than after it. `super_step`,
        // `visits` and `seq` all ride in a `Deserialize` checkpoint and were all bumped with
        // a plain `+= 1`: a persisted file claiming `super_step: u32::MAX` panicked the host
        // in a debug build and, worse, wrapped to zero in release, where the step ceiling it
        // feeds then reads as a completely unspent budget.
        //
        // `seq` is the one that is genuinely reachable, and finding that took two wrong
        // attempts worth recording. `super_step` and `visits` are also restored and were also
        // bumped with a plain `+=`, but neither can overflow: each is compared against a
        // `u32` ceiling first, and `super_step >= max_super_steps` is already true at
        // `u32::MAX` whatever the ceiling is set to, so the session stops before the
        // increment. Both baits passed with the guard removed and said so.
        //
        // `seq` has no ceiling, it is a step counter, not a budget, so a checkpoint
        // claiming `u32::MAX` reaches the increment on the very next emitted record.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();

        let mut checkpoint = s.checkpoint();
        checkpoint.seq = u32::MAX;
        let restored: GraphCheckpoint<Trace> =
            serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap())
                .expect("round-trips the way a state file arrives");

        let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
        resumed.start();
        resumed
            .feed_node_results(vec![out("a")])
            .expect("the run continues, nothing here is a budget");
        assert_eq!(
            resumed.checkpoint().seq,
            u32::MAX,
            "a saturated sequence must stay saturated rather than wrapping round to zero and \
             renumbering records that were already persisted"
        );
    }

    #[test]
    fn a_pause_does_not_launder_the_wall_clock_budget() {
        // Consumed wall clock rides in the checkpoint. If a resume restarted the clock, a
        // run could pause-and-resume its way past any ceiling, the bound would be advisory.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        s.feed_node_results(vec![out("a")]).unwrap(); // frontier = [b]

        let mut checkpoint = s.checkpoint();
        checkpoint.consumed = Duration::from_secs(3600); // an hour went into the first segment
        let bounds = GraphBounds {
            wall_clock: Duration::from_secs(60),
            ..GraphBounds::default()
        };
        let mut resumed = GraphSession::resume(&graph, bounds, checkpoint);
        assert_eq!(
            resumed.start(),
            GraphTurn::Stopped(GraphStopReason::WallClockExceeded)
        );
        assert_eq!(
            resumed.state().visited,
            vec!["a"],
            "`b` must not have been handed out"
        );
    }

    #[test]
    fn a_finished_session_stays_finished_and_refuses_further_driving() {
        // A driver that loses track and keeps pushing must get a typed refusal, never a
        // second fold of the same update into a state that was already reported as final.
        let graph = Graph::builder()
            .node(node("a"))
            .entry("a")
            .edge("a", END)
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        assert_eq!(
            s.feed_node_results(vec![out("a")]).unwrap(),
            GraphTurn::Finished
        );
        assert_eq!(s.start(), GraphTurn::Finished, "asking again is idempotent");
        assert!(matches!(
            s.feed_node_results(vec![out("a")]),
            Err(GraphSessionError::SessionOver)
        ));
        assert!(matches!(
            s.resume_from_interrupt(Some("late approval".into())),
            Err(GraphSessionError::SessionOver)
        ));
        assert_eq!(
            s.state().visited,
            vec!["a"],
            "nothing was applied after the run ended"
        );
    }

    #[test]
    fn resuming_a_session_that_is_not_paused_is_refused_and_applies_no_decision() {
        // `resume_from_interrupt` is the only door a human decision comes through. Accepting
        // one while the graph is mid-run would fold an unreviewed update into the state, so
        // the refusal must happen BEFORE the update is applied.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        assert_eq!(s.start(), GraphTurn::RunNodes(vec!["a".into()]));
        assert!(matches!(
            s.resume_from_interrupt(Some("approved".into())),
            Err(GraphSessionError::NotAwaitingHuman)
        ));
        assert!(
            s.state().visited.is_empty(),
            "a refused resume must not apply the decision"
        );
    }

    #[test]
    fn an_interrupt_holds_until_a_human_decides_and_is_recorded_once() {
        // Re-asking for the pending turn (a UI polling the run, a driver restarting) must
        // neither clear the approval gate nor spam the audit trail with duplicate pauses.
        let graph = Graph::builder()
            .node(node("act"))
            .entry("act")
            .edge("act", END)
            .interrupt_before("act")
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        assert_eq!(s.start(), GraphTurn::Interrupted(vec!["act".into()]));
        assert_eq!(s.start(), GraphTurn::Interrupted(vec!["act".into()]));
        assert_eq!(s.start(), GraphTurn::Interrupted(vec!["act".into()]));
        let pauses = s
            .drain_records()
            .iter()
            .filter(|r| r.kind == NodeRecordKind::Interrupted)
            .count();
        assert_eq!(pauses, 1);
        assert!(
            s.state().visited.is_empty(),
            "the gated node must not have run"
        );
    }

    #[test]
    fn an_outcome_for_a_node_outside_the_graph_folds_in_but_routes_nowhere() {
        // Outcomes arrive from a driver that may be relaying results across a process
        // boundary. A name this graph cannot route must not panic and must not invent a
        // frontier, the reducer still owns the update, the topology still owns the routing.
        let graph = Graph::builder()
            .node(node("a"))
            .entry("a")
            .edge("a", END)
            .build()
            .unwrap();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        let turn = s.feed_node_results(vec![out("ghost")]).unwrap();
        assert_eq!(turn, GraphTurn::Finished);
        assert_eq!(s.state().visited, vec!["ghost"]);
    }

    #[test]
    fn the_session_debug_shows_where_the_run_is_without_dumping_the_state() {
        // The state is the workflow's blackboard, it holds whatever the run is reasoning
        // over, including untrusted evidence. A `{:?}` of the session in a log line reports
        // POSITION only; the hand-written impl is what keeps the state out of the log.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        let rendered = format!("{s:?}");
        assert!(rendered.starts_with("GraphSession {"), "{rendered}");
        assert!(rendered.contains(r#"frontier: ["a"]"#), "{rendered}");
        assert!(rendered.contains("super_step: 0"), "{rendered}");
        assert!(rendered.contains("phase: Run"), "{rendered}");
        assert!(rendered.contains("stopped: None"), "{rendered}");
        assert!(
            !rendered.contains("visited"),
            "the shared state leaked into the debug line: {rendered}"
        );

        s.feed_node_results(vec![out("a")]).unwrap();
        let rendered = format!("{s:?}");
        assert!(rendered.contains(r#"frontier: ["b"]"#), "{rendered}");
        assert!(rendered.contains("super_step: 1"), "{rendered}");
    }

    #[test]
    fn a_node_outcome_debug_names_the_node_and_its_timing_but_not_the_update() {
        // `S::Update` carries the node's product (model output, retrieved text). It has no
        // Debug bound and must never be printed; the timing and the node name are what a
        // driver's log needs.
        let outcome = NodeOutcome::<Trace> {
            node: "retrieve".to_string(),
            update: "leaked-evidence".to_string(),
            duration: Some(Duration::from_millis(7)),
        };
        let rendered = format!("{outcome:?}");
        assert!(rendered.starts_with("NodeOutcome {"), "{rendered}");
        assert!(rendered.contains(r#"node: "retrieve""#), "{rendered}");
        assert!(rendered.contains("duration: Some(7ms)"), "{rendered}");
        assert!(
            !rendered.contains("leaked-evidence"),
            "the update leaked into the debug line: {rendered}"
        );
    }

    #[test]
    fn into_state_hands_back_the_final_state() {
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        s.start();
        s.feed_node_results(vec![out("a")]).unwrap();
        assert_eq!(
            s.feed_node_results(vec![out("b")]).unwrap(),
            GraphTurn::Finished
        );
        // Consuming the session yields the same state it was reporting, not a fresh one.
        let final_state = s.into_state();
        assert_eq!(final_state.visited, vec!["a", "b"]);
    }

    #[tokio::test]
    async fn feeding_real_node_bodies_back_drives_the_session_to_the_end() {
        // The session is sans-IO: it never runs a body. This closes the loop the driver
        // actually walks, the update a node returns is exactly what the reducer folds in,
        // and the frontier the session hands out only ever names real graph nodes.
        let graph = linear_graph();
        let mut s = GraphSession::new(&graph, GraphBounds::default(), trace());
        let mut turn = s.start();
        let mut super_steps = 0;
        loop {
            match turn {
                GraphTurn::RunNodes(names) => {
                    let mut outcomes = Vec::new();
                    for name in names {
                        let body = graph
                            .node(&name)
                            .expect("the frontier only names registered nodes");
                        let update = body
                            .run(s.state(), &crate::graph::NodeContext::anonymous())
                            .await
                            .expect("these nodes cannot fail");
                        outcomes.push(NodeOutcome {
                            node: name,
                            update,
                            duration: None,
                        });
                    }
                    turn = s.feed_node_results(outcomes).unwrap();
                    super_steps += 1;
                }
                GraphTurn::Finished => break,
                other => panic!("unexpected turn {other:?}"),
            }
        }
        assert_eq!(super_steps, 2);
        assert_eq!(s.state().visited, vec!["a", "b"]);
        assert_eq!(s.super_step(), 2);
    }
}
