//! The async graph driver: runs the node bodies the [`GraphSession`] asks for (concurrently
//! on a fan-out), times them, streams progress events, persists the audit trail as it goes,
//! and checkpoints on a human-in-the-loop interrupt. The session stays the authority.

use std::fmt;
use std::sync::Mutex;
use std::time::Instant;

use async_trait::async_trait;
use futures_util::future::join_all;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

use super::GraphState;
use super::node::NodeError;
use super::session::{
    GraphCheckpoint, GraphSession, GraphSessionError, GraphStopReason, GraphTurn, NodeOutcome,
    NodeRecord,
};

/// A graph-record persistence failure.
///
/// The payload is private so the message can gain structure later without a breaking
/// change: construct with [`msg`](GraphRecorderError::msg), read through
/// [`message`](GraphRecorderError::message) or `Display` (which adds the layer-naming
/// prefix).
#[derive(Debug, Error)]
#[error("graph recorder failure: {0}")]
pub struct GraphRecorderError(String);

impl GraphRecorderError {
    /// A failure with the given message.
    pub fn msg(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The failure message, without the `Display` prefix.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// A durable sink for [`NodeRecord`]s, the workflow analogue of
/// [`Recorder`](crate::record::Recorder).
#[async_trait]
pub trait GraphRecorder: Send + Sync {
    /// Persist one node record.
    ///
    /// # Errors
    ///
    /// [`GraphRecorderError`] when the record cannot be persisted, audit-first, so the run
    /// then fails rather than continuing unaudited.
    async fn record(&self, record: &NodeRecord) -> Result<(), GraphRecorderError>;
}

/// An in-memory graph recorder: the reference implementation and test workhorse.
///
/// **It grows without bound, on purpose**, the same trade as
/// [`InMemoryRecorder`](crate::record::InMemoryRecorder), for the same reason. An audit
/// trail that silently forgets is worse than one that grows, so nothing here evicts a record
/// to make room, and a long-lived service sharing one holds every node of every workflow it
/// has ever run. Write a [`GraphRecorder`] that persists, or use no recorder at all where
/// the trail genuinely is not wanted. [`len`](Self::len) reports the growth without cloning
/// the records, which [`records`](Self::records) does.
#[derive(Default, Debug)]
pub struct InMemoryGraphRecorder {
    records: Mutex<Vec<NodeRecord>>,
}

impl InMemoryGraphRecorder {
    /// An empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// How many records are held, without cloning them.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// Whether nothing has been recorded yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A snapshot of everything recorded so far, in order. Poison-recovers.
    pub fn records(&self) -> Vec<NodeRecord> {
        self.records
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}

#[async_trait]
impl GraphRecorder for InMemoryGraphRecorder {
    async fn record(&self, record: &NodeRecord) -> Result<(), GraphRecorderError> {
        self.records
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(record.clone());
        Ok(())
    }
}

/// A graph run failure (outside the honest budget stops).
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GraphError {
    /// A node body returned an error; the run fails fast.
    #[error("node `{node}` failed: {message}")]
    NodeFailed {
        /// The failing node.
        node: String,
        /// Its error message.
        message: String,
    },
    /// A conditional router named a node that does not exist.
    #[error("graph routed to unknown node `{0}`")]
    UnknownNode(String),
    /// The driver misused the session (a framework bug if it ever happens).
    #[error(transparent)]
    Session(#[from] GraphSessionError),
    /// A node record could not be persisted.
    #[error(transparent)]
    Recorder(#[from] GraphRecorderError),
}

/// A progress event streamed as a run happens, wire it to a console/UI for live progress.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum GraphEvent {
    /// A super-step began; these nodes are about to run.
    SuperStepStarted {
        /// The completed-super-step count at the start of this step.
        super_step: u32,
        /// The nodes about to run.
        nodes: Vec<String>,
    },
    /// A node finished running.
    NodeFinished {
        /// The node.
        node: String,
        /// How long it took, in milliseconds.
        duration_ms: u64,
    },
    /// The run paused at a human-in-the-loop interrupt.
    Interrupted {
        /// The nodes about to run once resumed.
        nodes: Vec<String>,
    },
    /// The run reached the end.
    Finished,
    /// The run stopped on a budget.
    Stopped {
        /// Why.
        reason: GraphStopReason,
    },
    /// A node failed and the run is failing fast.
    Failed {
        /// The failing node.
        node: String,
        /// Its error message.
        error: String,
    },
}

/// How a graph run ended.
///
/// **Deliberately exhaustive**, no `#[non_exhaustive]`, matching
/// [`RunOutcome`](crate::runner::RunOutcome). Every terminal state must be handled, an
/// `Interrupted` absorbed by a wildcard arm is a paused human-in-the-loop run silently
/// treated as over. A new way for a graph run to end changes the sans-IO protocol and is
/// semantically breaking regardless of any attribute; the compile error is the feature.
pub enum GraphOutcome<S: GraphState> {
    /// The run reached the end.
    Finished {
        /// The final state.
        state: S,
    },
    /// The run stopped on a budget, an honest exhaustion the consumer handles.
    Stopped {
        /// Why.
        reason: GraphStopReason,
        /// The state at the stop.
        state: S,
    },
    /// The run paused at a human-in-the-loop interrupt. Persist the checkpoint, collect the
    /// decision, then resume with [`GraphSession::resume`] + a fresh [`GraphRunner`].
    Interrupted {
        /// The nodes about to run once resumed.
        nodes: Vec<String>,
        /// The checkpoint to resume from.
        checkpoint: GraphCheckpoint<S>,
    },
    /// The run failed outside the session's control (a node error, an unknown route, a
    /// recorder failure). The records written so far survive.
    Failed {
        /// What failed.
        error: GraphError,
        /// The state at the failure.
        state: S,
    },
}

impl<S: GraphState> fmt::Debug for GraphOutcome<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Finished { .. } => f.debug_struct("Finished").finish_non_exhaustive(),
            Self::Stopped { reason, .. } => f
                .debug_struct("Stopped")
                .field("reason", reason)
                .finish_non_exhaustive(),
            Self::Interrupted { nodes, .. } => f
                .debug_struct("Interrupted")
                .field("nodes", nodes)
                .finish_non_exhaustive(),
            Self::Failed { error, .. } => f
                .debug_struct("Failed")
                .field("error", error)
                .finish_non_exhaustive(),
        }
    }
}

/// Drives a [`GraphSession`] to completion.
pub struct GraphRunner<'a> {
    recorder: Option<&'a dyn GraphRecorder>,
    caller: Option<&'a crate::tool::Caller>,
    ledger: Option<std::sync::Arc<dyn crate::ledger::SpendLedger>>,
    /// Which nested graph this runner is driving, `None` at the top. Framework-managed:
    /// a `SubgraphNode` sets it, so records from the two layers stay tellable apart in one
    /// sink. Not a consumer knob, because a consumer cannot know the path.
    scope: Option<String>,
}

impl Default for GraphRunner<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for GraphRunner<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GraphRunner")
            .field("recording", &self.recorder.is_some())
            .finish_non_exhaustive()
    }
}

impl<'a> GraphRunner<'a> {
    /// A runner with no recorder.
    pub fn new() -> Self {
        Self {
            recorder: None,
            caller: None,
            ledger: None,
            scope: None,
        }
    }

    /// Persist node records incrementally through `recorder`. With one attached, a
    /// persistence failure fails the run, the audit trail is not optional.
    #[must_use]
    pub fn with_recorder(mut self, recorder: &'a dyn GraphRecorder) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Stamp every node record with the run's identity, who it acted for, and when.
    ///
    /// Without this a graph's trail carries no identity at all: `seq` restarts at 1 per run,
    /// so two runs sharing a recorder interleave rows with identical numbers and nothing says
    /// which run wrote them. `Runner` has stamped its step records for a while; this is the
    /// same seam on the graph side, which was simply left behind.
    ///
    /// It is also the **join key**. A graph writes node records to a
    /// [`GraphRecorder`] while its [`AgenticNode`](crate::graph::AgenticNode)s write their
    /// inner steps to a [`Recorder`](crate::record::Recorder). Both carry this same identity
    ///, a node without a caller of its own inherits it through
    /// [`NodeContext`](crate::graph::NodeContext), subgraphs included, so "what did the
    /// `triage` node actually do" is a join on `run_id` rather than a guess from timestamps.
    /// Setting it on each node used to be the only way, and a node anyone missed wrote an
    /// unattributable trail.
    #[must_use]
    pub fn with_caller(mut self, caller: &'a crate::tool::Caller) -> Self {
        self.caller = Some(caller);
        self
    }

    /// Meter the whole workflow against one [`SpendLedger`](crate::ledger::SpendLedger), the
    /// only ceiling in the crate that outlives a single run.
    ///
    /// Every ceiling in [`GraphBounds`](crate::graph::GraphBounds) is per-run, so a thousand
    /// runs each finishing inside a $5 budget spend $5,000 and every one of them honestly
    /// reports itself within budget. A ledger is what sees the thousand.
    ///
    /// It could be attached only to individual
    /// [`AgenticNode`](crate::graph::AgenticNode)s, which put a **run-level** budget at the
    /// **node** level: a workflow's budget had to be repeated on every node that might spend,
    /// and a node anyone forgot spent outside it without failing or warning. Attached here it
    /// reaches every node that drives a model, including the nodes of a
    /// [`SubgraphNode`](crate::graph::SubgraphNode), which is where a graph's spend
    /// concentrates, and where a per-node ledger stopped.
    ///
    /// A node with a ledger of its own keeps it; the two are never both consulted. Give the
    /// runner a [`with_caller`](Self::with_caller) identity as well, or the ledger keys on
    /// each node's name and cannot tell the nodes belong to one run.
    #[must_use]
    pub fn with_spend_ledger(
        mut self,
        ledger: std::sync::Arc<dyn crate::ledger::SpendLedger>,
    ) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// Record every row as written inside `scope`, the `/`-joined path of subgraph nodes
    /// enclosing this graph. `pub(crate)`: a consumer cannot know the path, and the whole
    /// point is that the framework fills it in.
    #[must_use]
    pub(crate) fn within(mut self, scope: String) -> Self {
        self.scope = Some(scope);
        self
    }

    async fn persist<S: GraphState>(
        &self,
        session: &mut GraphSession<'_, S>,
    ) -> Result<(), GraphRecorderError> {
        let Some(recorder) = self.recorder else {
            return Ok(());
        };
        for record in session.drain_records() {
            // Identity and time are stamped HERE, between the kernel and the sink, the same
            // seam `Runner::persist` uses, for the same reason: the graph session emits what
            // happened, and only the driver knows who the run acted for and what time it is.
            //
            // Without it a graph's trail had no identity at all. `seq` restarts at 1 per run,
            // so two runs sharing a recorder interleaved rows with identical numbers and
            // nothing said which run wrote them.
            let record = match self.caller {
                Some(caller) => record.stamped(
                    Some(caller.run_id()),
                    caller.realm(),
                    caller.principal(),
                    crate::step::unix_millis(),
                ),
                None => record,
            };
            // Stamped whether or not there is a caller: `seq` is unique per GRAPH, so a
            // nested run sharing this sink collides on it regardless of who the run acted
            // for. Identity says whose run; this says which layer of it.
            let record = record.within(self.scope.as_deref());
            recorder.record(&record).await?;
        }
        Ok(())
    }

    /// Drive `session` to an outcome.
    pub async fn run<S>(&self, session: &mut GraphSession<'_, S>) -> GraphOutcome<S>
    where
        S: GraphState + Serialize + DeserializeOwned,
    {
        self.run_streamed(session, &mut |_event| {}).await
    }

    /// Drive `session` to an outcome, streaming a [`GraphEvent`] for every transition.
    pub async fn run_streamed<S>(
        &self,
        session: &mut GraphSession<'_, S>,
        on_event: &mut (dyn FnMut(GraphEvent) + Send),
    ) -> GraphOutcome<S>
    where
        S: GraphState + Serialize + DeserializeOwned,
    {
        let mut turn = session.start();
        loop {
            // Audit-first: persist whatever the last transition emitted before acting.
            if let Err(error) = self.persist(session).await {
                return GraphOutcome::Failed {
                    error: error.into(),
                    state: session.state().clone(),
                };
            }
            match turn {
                GraphTurn::RunNodes(names) => {
                    on_event(GraphEvent::SuperStepStarted {
                        super_step: session.super_step(),
                        nodes: names.clone(),
                    });
                    // Fetch node bodies (clone the Arcs so we hold no borrow on the session
                    // across the awaits below).
                    let mut bodies = Vec::with_capacity(names.len());
                    for name in &names {
                        match session.graph().node(name) {
                            Some(node) => bodies.push((name.clone(), node.clone())),
                            None => {
                                on_event(GraphEvent::Failed {
                                    node: name.clone(),
                                    error: "unknown node".into(),
                                });
                                // Recorded, exactly as a failing node body is. A static edge
                                // to a missing node is refused by `Graph::build`, so the way
                                // to reach here is a CONDITIONAL router returning a name that
                                // no longer exists, a renamed node, a typo in a match arm,
                                // and a router is a closure over state, which nothing can
                                // validate ahead of time.
                                //
                                // Without this the run failed with the reason living only in
                                // a stream event: a consumer reading persisted records saw a
                                // workflow that simply stopped. That is the asymmetry the
                                // node-failure path below already argues against at length.
                                session.record_failure(
                                    name,
                                    "no node with this name is registered, a conditional \
                                     edge routed to it, and only static edges can be checked \
                                     when the graph is built",
                                );
                                let _ = self.persist(session).await;
                                return GraphOutcome::Failed {
                                    error: GraphError::UnknownNode(name.clone()),
                                    state: session.state().clone(),
                                };
                            }
                        }
                    }
                    // Run the frontier concurrently against a shared snapshot; time each.
                    // Each body runs under its own Node::timeout: the wall clock is only
                    // checked between super-steps, so without this timer one body that
                    // stops making progress would hold the run past every GraphBounds
                    // ceiling. The elapse becomes a NodeError and rides the same audited
                    // fail-fast path as any other body error.
                    let snapshot = session.state().clone();
                    // Built once per super-step, not per node: it is what the DRIVER knows
                    // about this run, and every node in the wave is in the same run. Handing
                    // it down is the whole point - a node had no way to learn whose run it
                    // was part of, so `AgenticNode` fell back to its own name as a run id.
                    let node_context = match self.caller {
                        Some(caller) => crate::graph::NodeContext::for_caller(caller.clone()),
                        None => crate::graph::NodeContext::anonymous(),
                    };
                    let node_context = match &self.ledger {
                        Some(ledger) => {
                            node_context.with_spend_ledger(std::sync::Arc::clone(ledger))
                        }
                        None => node_context,
                    };
                    // So a subgraph can extend the path rather than restart it, and a graph
                    // three deep records `outer/middle/inner` instead of three `inner`s.
                    let node_context = match &self.scope {
                        Some(scope) => node_context.within(scope.clone()),
                        None => node_context,
                    };
                    let node_context = match self.recorder {
                        Some(recorder) => node_context.recording_to(recorder),
                        None => node_context,
                    };
                    let node_context = &node_context;
                    // What the RUN has left, read once before the wave launches: every node
                    // in it starts now, so they share one deadline.
                    //
                    // A node's own `timeout` is ITS ceiling, and the two numbers are
                    // unrelated. Worse, they compose the wrong way: `RetryNode` advertises
                    // its inner body times every attempt, `FallbackNode` advertises both
                    // bodies, and each is right about what it owes -- so a retry-wrapped
                    // agentic node can honestly advertise an hour inside a run whose whole
                    // budget is ten minutes. With only that timer, `wall_clock` was
                    // overrunnable by a whole node body: 600s of budget and a stock 300s
                    // node is already 50% over, because the ceiling is checked BETWEEN
                    // super-steps and a body dispatched at 599s answers to nothing else.
                    //
                    // So the run's remaining budget is the harder of the two ceilings. The
                    // decorators keep advertising what they owe; this is the point that
                    // knows what the run can still afford.
                    let remaining = session.remaining_wall_clock();
                    let futures = bodies.into_iter().map(|(name, node)| {
                        let snap = &snapshot;
                        async move {
                            let started = Instant::now();
                            let own = node.timeout();
                            let limit = own.min(remaining);
                            // `run_metered`, not `run`: a node that spends must be able to
                            // say so, or the aggregate ceilings have nothing to count. Pure
                            // nodes take the trait default and report nothing.
                            // Whether the RUN's deadline is what ended this body, not
                            // merely whether the clamp applied. With stock bounds the clamp
                            // applies to almost every node (600s of budget against a retry
                            // that advertises 600s for its two attempts), so conflating the
                            // two turned every ordinary node FAILURE in such a graph into a
                            // budget stop. Five tests caught it, which is the only reason
                            // this reads as an obvious distinction now.
                            let mut cut = false;
                            let result = match tokio::time::timeout(
                                limit,
                                node.run_metered(snap, node_context),
                            )
                            .await
                            {
                                Ok(result) => result,
                                // Which ceiling fired changes who should read the message:
                                // its own timer is a node that hung, the run's is a run that
                                // ran out of budget. Saying "timed out after 1.2ms" for the
                                // second sends someone hunting a bug in a healthy node.
                                Err(_) if limit < own => {
                                    cut = true;
                                    Err(NodeError::msg(format!(
                                        "cut off after {limit:?}: the run's wall-clock budget \
                                         ran out (this node's own ceiling is {own:?})"
                                    )))
                                }
                                Err(_) => Err(NodeError::msg(format!("timed out after {limit:?}"))),
                            };
                            (name, result, started.elapsed(), cut)
                        }
                    });
                    let results = join_all(futures).await;

                    let mut outcomes = Vec::with_capacity(results.len());
                    // A node cut off by the RUN's deadline is not a failing node, and
                    // reporting it as one pages the wrong person: the outcome an operator
                    // needs is `Stopped(WallClockExceeded)`, the same one they would have
                    // got had the clock crossed between super-steps instead of during one.
                    // A genuine failure still outranks it -- a real defect is more
                    // informative than "we ran out of time" -- so this only fires when
                    // nothing else in the wave actually broke.
                    let mut cut_by_deadline: Vec<String> = Vec::new();
                    for (name, result, elapsed, cut) in results {
                        match result {
                            Ok((update, usage)) => {
                                on_event(GraphEvent::NodeFinished {
                                    node: name.clone(),
                                    duration_ms: elapsed.as_millis() as u64,
                                });
                                // Accrued as each node lands, BEFORE the batch is fed and
                                // before the next super-step's ceiling check, so spend from
                                // a super-step that later fails is still counted. A run that
                                // burned tokens and then failed did burn them.
                                session.accrue_usage(&usage);
                                outcomes.push(NodeOutcome {
                                    node: name,
                                    update,
                                    duration: Some(elapsed),
                                });
                            }
                            Err(error) if cut => {
                                // Spend still counts: the body ran, it just did not finish.
                                session.accrue_usage(&error.usage());
                                cut_by_deadline.push(name);
                            }
                            Err(error) => {
                                // A failing node has usually already spent something, and a
                                // budget that ignored it would widen with every retry:
                                // `RetryNode` re-runs a failed body, so an expensive
                                // subgraph failing repeatedly would spend over and over
                                // while the ceiling counted nothing.
                                session.accrue_usage(&error.usage());
                                on_event(GraphEvent::Failed {
                                    node: name.clone(),
                                    error: error.message().to_string(),
                                });
                                // Audit-first, and that has to include the siblings. A
                                // fan-out super-step only reaches `feed_node_results`, where
                                // `Ran` records are emitted, once every node in the frontier
                                // returns. Aborting here used to discard `outcomes` whole, so
                                // a sibling that really ran, and performed real side effects,
                                // left NO durable record while the streamed events showed it
                                // finishing. The trail said the action never happened.
                                for done in &outcomes {
                                    session.record_ran(&done.node, done.duration);
                                }
                                session.record_failure(&name, error.message());
                                let _ = self.persist(session).await;
                                return GraphOutcome::Failed {
                                    error: GraphError::NodeFailed {
                                        node: name,
                                        message: error.message().to_string(),
                                    },
                                    state: session.state().clone(),
                                };
                            }
                        }
                    }
                    if !cut_by_deadline.is_empty() {
                        // Same audit-first order as the failure path above: siblings that
                        // really ran get their `Ran` records before the run ends, or the
                        // trail shows a side effect that never happened.
                        for done in &outcomes {
                            session.record_ran(&done.node, done.duration);
                        }
                        session.record_note(&format!(
                            "cut off by the run's wall-clock budget: {}",
                            cut_by_deadline.join(", ")
                        ));
                        // The stop is explicit, and it has to be. Feeding the completed
                        // subset and letting the next ceiling check catch the elapse reads
                        // like the tidier version of this, and it is wrong: a wave where
                        // EVERY body was cut feeds nothing, so the next frontier is empty,
                        // and `compute_run_turn` tests for an empty frontier BEFORE it tests
                        // the clock -- deliberately, so a run finishing as the clock crosses
                        // reports `Finished` rather than a spurious stop. A run whose only
                        // node was cut off would take that same door and report success.
                        //
                        // Routed back through the kernel rather than returned from here, so
                        // the stop is indistinguishable from any other: same trail record,
                        // same event, same outcome. Its note is written for a hand-driver
                        // and reads conservatively -- it names the whole frontier as in
                        // flight and says whether they ran is not knowable. The `Ran`
                        // records emitted just above are the precise answer for the ones
                        // that finished, and they come first.
                        turn = session.stop_now(GraphStopReason::WallClockExceeded);
                        continue;
                    }
                    turn = match session.feed_node_results(outcomes) {
                        Ok(turn) => turn,
                        Err(error) => {
                            // A driver-sequencing bug rather than a workflow failure, and
                            // recorded for the same reason as the two above: the run ends,
                            // and a trail that does not say why leaves an operator with a
                            // graph that stopped for no reason it can see.
                            session.record_failure("__graph__", &error.to_string());
                            let _ = self.persist(session).await;
                            return GraphOutcome::Failed {
                                error: error.into(),
                                state: session.state().clone(),
                            };
                        }
                    };
                }
                GraphTurn::Interrupted(nodes) => {
                    on_event(GraphEvent::Interrupted {
                        nodes: nodes.clone(),
                    });
                    return GraphOutcome::Interrupted {
                        nodes,
                        checkpoint: session.checkpoint(),
                    };
                }
                GraphTurn::Finished => {
                    on_event(GraphEvent::Finished);
                    return GraphOutcome::Finished {
                        state: session.state().clone(),
                    };
                }
                GraphTurn::Stopped(reason) => {
                    on_event(GraphEvent::Stopped { reason });
                    return GraphOutcome::Stopped {
                        reason,
                        state: session.state().clone(),
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::node::{FnNode, Node, NodeError};
    use crate::graph::session::GraphBounds;
    use crate::graph::{END, Graph, GraphState};
    use serde::Deserialize;
    use std::time::Duration;

    #[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
    struct Counter {
        value: i64,
        log: Vec<String>,
    }
    impl GraphState for Counter {
        type Update = Step;
        fn apply(&mut self, update: Step) {
            self.value += update.delta;
            self.log.push(update.label);
        }
    }
    struct Step {
        delta: i64,
        label: String,
    }

    fn start_state() -> Counter {
        Counter {
            value: 0,
            log: Vec::new(),
        }
    }

    fn adder(name: &'static str, delta: i64) -> impl Node<Counter> {
        FnNode::new(name, move |_s: Counter| {
            std::future::ready(Ok(Step {
                delta,
                label: name.to_string(),
            }))
        })
    }

    #[tokio::test]
    async fn a_conditional_edge_to_a_missing_node_is_recorded_not_only_streamed() {
        // `Graph::build` refuses a STATIC edge to a node that does not exist, so the way to
        // reach this is a CONDITIONAL router returning a name that no longer does - a renamed
        // node, a typo in a match arm. A router is a closure over state, so nothing can check
        // its targets ahead of time; this is ordinary consumer code failing in the ordinary
        // way.
        //
        // The run failed correctly, and the reason lived only in a stream event: a consumer
        // reading persisted records saw a workflow that simply stopped. The node-failure path
        // beside it already argues at length against exactly that.
        let graph = Graph::builder()
            .node(adder("a", 1))
            .entry("a")
            .conditional("a", |_s: &Counter| {
                vec!["typo_never_registered".to_string()]
            })
            .build()
            .expect("a conditional edge cannot be validated at build time - that is the point");

        let recorder = InMemoryGraphRecorder::new();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let outcome = GraphRunner::new()
            .with_recorder(&recorder)
            .run(&mut session)
            .await;

        assert!(
            matches!(outcome, GraphOutcome::Failed { .. }),
            "the run must fail honestly: {outcome:?}"
        );
        let records = recorder.records();
        let failure = records
            .iter()
            .find(|r| r.kind == crate::graph::NodeRecordKind::Failed)
            .expect("the failure must be in the DURABLE trail, not only in the event stream");
        assert_eq!(failure.node, "typo_never_registered");
        assert!(
            failure
                .note
                .as_deref()
                .is_some_and(|n| n.contains("conditional")),
            "and it must say why a build-time check did not catch this: {:?}",
            failure.note
        );
        // The node that DID run is still recorded - the same reason the sibling case exists.
        assert!(
            records
                .iter()
                .any(|r| r.node == "a" && r.kind == crate::graph::NodeRecordKind::Ran),
            "the node that ran before the bad route must keep its record"
        );
    }

    #[tokio::test]
    async fn a_graph_trail_carries_identity_and_is_joinable_to_its_nodes_inner_steps() {
        // Two audit streams that could not be joined. `StepRecord` carries run_id/realm/
        // principal/recorded_at_ms; `NodeRecord`, its twin, written by the other driver,
        // carried none of them. So a graph's trail had no identity at all, and nothing keyed a
        // node record to the steps that node took inside itself.
        //
        // `seq` is not a substitute: it restarts at 1 per run, so two runs sharing one recorder
        // interleave rows with identical numbers and nothing says which run wrote which.
        use crate::tool::Caller;

        let graph = Graph::builder()
            .node(adder("a", 2))
            .node(adder("b", 5))
            .entry("a")
            .edge("a", "b")
            .edge("b", END)
            .build()
            .unwrap();

        let caller = Caller::new("graph-run-7")
            .with_realm("acme")
            .with_principal("user:dana");
        let recorder = InMemoryGraphRecorder::new();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let outcome = GraphRunner::new()
            .with_recorder(&recorder)
            .with_caller(&caller)
            .run(&mut session)
            .await;
        assert!(
            matches!(outcome, GraphOutcome::Finished { .. }),
            "{outcome:?}"
        );

        let records = recorder.records();
        assert!(!records.is_empty(), "the trail must have rows to inspect");
        for record in &records {
            assert_eq!(
                record.run_id.as_deref(),
                Some("graph-run-7"),
                "every node record must say which run wrote it, including the framework's own                  `finished` note"
            );
            assert_eq!(record.realm.as_deref(), Some("acme"));
            assert_eq!(record.principal.as_deref(), Some("user:dana"));
            assert!(
                record.recorded_at_ms.unwrap_or(0) > 1_700_000_000_000,
                "a real wall-clock stamp, not a zero standing in for one"
            );
        }

        // The join key is the same string an `AgenticNode` hands its inner `Runner` through the
        // very same `Caller`, so `NodeRecord.run_id == StepRecord.run_id` connects the two
        // streams. Assert on the shared source rather than trusting that both sides copied it.
        let step = crate::step::StepRecord::new(1, crate::step::StepKind::Note, "join").stamped(
            Some(caller.run_id()),
            caller.realm(),
            caller.principal(),
            None,
        );
        assert_eq!(
            records[0].run_id, step.run_id,
            "a node record and an inner step record must join on run_id"
        );
        assert_eq!(records[0].realm, step.realm);
        assert_eq!(records[0].principal, step.principal);

        // Without a caller the fields stay honestly unset rather than invented.
        let recorder = InMemoryGraphRecorder::new();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let _ = GraphRunner::new()
            .with_recorder(&recorder)
            .run(&mut session)
            .await;
        let records = recorder.records();
        assert!(!records.is_empty());
        assert!(
            records
                .iter()
                .all(|r| r.run_id.is_none() && r.recorded_at_ms.is_none()),
            "an unattributed run is labelled unattributed, never guessed"
        );
    }

    #[tokio::test]
    async fn a_linear_graph_runs_to_a_final_state_and_records() {
        let graph = Graph::builder()
            .node(adder("a", 2))
            .node(adder("b", 5))
            .entry("a")
            .edge("a", "b")
            .edge("b", END)
            .build()
            .unwrap();
        let recorder = InMemoryGraphRecorder::new();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let outcome = GraphRunner::new()
            .with_recorder(&recorder)
            .run(&mut session)
            .await;
        match outcome {
            GraphOutcome::Finished { state } => {
                assert_eq!(state.value, 7);
                assert_eq!(state.log, vec!["a", "b"]);
            }
            other => panic!("expected Finished, got {other:?}"),
        }
        // The audit trail has both node runs (plus a framework "finished" note).
        let ran = recorder
            .records()
            .into_iter()
            .filter(|r| r.kind == crate::graph::NodeRecordKind::Ran)
            .count();
        assert_eq!(ran, 2);
    }

    #[tokio::test]
    async fn fan_out_runs_branches_concurrently_and_joins() {
        // start → {l, r} → join → END. l:+1, r:+10, join:+100.
        let graph = Graph::builder()
            .node(adder("start", 0))
            .node(adder("l", 1))
            .node(adder("r", 10))
            .node(adder("join", 100))
            .entry("start")
            .fan_out("start", ["l", "r"])
            .edge("l", "join")
            .edge("r", "join")
            .edge("join", END)
            .build()
            .unwrap();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let outcome = GraphRunner::new().run(&mut session).await;
        match outcome {
            GraphOutcome::Finished { state } => assert_eq!(state.value, 111),
            other => panic!("expected Finished, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_sibling_that_ran_is_recorded_even_when_another_node_in_the_step_fails() {
        // A fan-out runs its nodes concurrently and only reaches `feed_node_results`, where
        // `Ran` records are emitted, once ALL of them return. Aborting on the first error
        // discarded the collected outcomes whole, so a sibling that really ran, and in a
        // security product would have performed a real irreversible action, left no durable
        // record. The streamed events showed it finishing; the audit trail did not.
        //
        // That is the wrong direction to disagree in: an operator reading the trail would
        // conclude the action never happened.
        let graph = Graph::builder()
            .node(adder("start", 0))
            .node(adder("acted", 7))
            .node(FnNode::new("failed", |_s: Counter| async move {
                Err::<Step, _>(NodeError::msg("intel feed unreachable"))
            }))
            .entry("start")
            .fan_out("start", ["acted", "failed"])
            .edge("acted", END)
            .edge("failed", END)
            .build()
            .unwrap();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let outcome = GraphRunner::new().run(&mut session).await;
        assert!(
            matches!(outcome, GraphOutcome::Failed { .. }),
            "{outcome:?}"
        );

        let records = session.drain_records();
        let ran: Vec<&str> = records
            .iter()
            .filter(|r| r.kind == crate::graph::NodeRecordKind::Ran)
            .map(|r| r.node.as_str())
            .collect();
        assert!(
            ran.contains(&"acted"),
            "the sibling that ran must appear in the trail; got {ran:?}"
        );
        assert!(
            records
                .iter()
                .any(|r| r.kind == crate::graph::NodeRecordKind::Failed && r.node == "failed"),
            "and the failure itself is still recorded"
        );
    }

    #[tokio::test]
    async fn a_failing_node_fails_the_run() {
        let boom = FnNode::new("boom", |_s: Counter| async move {
            Err::<Step, _>(NodeError::msg("kaboom"))
        });
        let graph = Graph::builder()
            .node(boom)
            .entry("boom")
            .edge("boom", END)
            .build()
            .unwrap();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let outcome = GraphRunner::new().run(&mut session).await;
        assert!(matches!(
            outcome,
            GraphOutcome::Failed {
                error: GraphError::NodeFailed { .. },
                ..
            }
        ));
    }

    #[tokio::test]
    async fn an_interrupt_returns_a_checkpoint_that_resumes_to_completion() {
        let graph = Graph::builder()
            .node(adder("prep", 1))
            .node(adder("act", 10))
            .entry("prep")
            .edge("prep", "act")
            .edge("act", END)
            .interrupt_before("act")
            .build()
            .unwrap();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let outcome = GraphRunner::new().run(&mut session).await;
        let checkpoint = match outcome {
            GraphOutcome::Interrupted { nodes, checkpoint } => {
                assert_eq!(nodes, vec!["act".to_string()]);
                assert_eq!(checkpoint.state.value, 1); // prep ran, act paused
                checkpoint
            }
            other => panic!("expected Interrupted, got {other:?}"),
        };
        // Persist/serialize the checkpoint across the pause, then resume.
        let json = serde_json::to_string(&checkpoint).unwrap();
        let restored: GraphCheckpoint<Counter> = serde_json::from_str(&json).unwrap();
        let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
        // The human approves without changing state; act runs.
        let _ = resumed.resume_from_interrupt(None).unwrap();
        let outcome = GraphRunner::new().run(&mut resumed).await;
        match outcome {
            GraphOutcome::Finished { state } => assert_eq!(state.value, 11),
            other => panic!("expected Finished after resume, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_two_events_that_end_a_run_early_reach_the_stream_too() {
        // `streamed_events_report_progress` covers a run that finishes: SuperStepStarted,
        // NodeFinished, Finished. The other two ways a run ends - paused for a human, stopped
        // on a budget - were emitted by code no test observed, which is the same gap
        // `RunnerEvent::LedgerDenied` had.
        //
        // They are also the two moments a progress view most needs. A workflow that pauses
        // for an approval and one that stops on its ceiling both look, to a UI driven off
        // this stream, exactly like a workflow that went quiet.

        // ---- paused for a human.
        let gated = Graph::builder()
            .node(adder("approve", 1))
            .entry("approve")
            .edge("approve", END)
            .interrupt_before("approve")
            .build()
            .unwrap();
        let mut session = GraphSession::new(&gated, GraphBounds::default(), start_state());
        let mut events = Vec::new();
        let outcome = GraphRunner::new()
            .run_streamed(&mut session, &mut |event| events.push(event))
            .await;
        assert!(
            matches!(outcome, GraphOutcome::Interrupted { .. }),
            "{outcome:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GraphEvent::Interrupted { .. })),
            "a pause for a human must reach the stream: {events:?}"
        );

        // ---- stopped on a ceiling. `a` loops to itself under a visit cap of one.
        let cyclic = Graph::builder()
            .node(adder("a", 1))
            .entry("a")
            .edge("a", "a")
            .build()
            .unwrap();
        let mut session = GraphSession::new(
            &cyclic,
            GraphBounds::default().with_max_node_visits(1),
            start_state(),
        );
        let mut events = Vec::new();
        let outcome = GraphRunner::new()
            .run_streamed(&mut session, &mut |event| events.push(event))
            .await;
        assert!(
            matches!(outcome, GraphOutcome::Stopped { .. }),
            "{outcome:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GraphEvent::Stopped { .. })),
            "a run stopped by its own ceiling must say so on the stream, not go quiet: \
             {events:?}"
        );
    }

    #[tokio::test]
    async fn streamed_events_report_progress() {
        let graph = Graph::builder()
            .node(adder("a", 1))
            .entry("a")
            .edge("a", END)
            .build()
            .unwrap();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let mut events = Vec::new();
        let outcome = GraphRunner::new()
            .run_streamed(&mut session, &mut |event| events.push(event))
            .await;
        assert!(matches!(outcome, GraphOutcome::Finished { .. }));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GraphEvent::SuperStepStarted { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GraphEvent::NodeFinished { .. }))
        );
        assert!(events.iter().any(|e| matches!(e, GraphEvent::Finished)));
    }

    /// A recorder whose sink is down: every write is refused, and it remembers what it was
    /// asked to write so a test can prove the driver stopped at the first refusal.
    struct FailingRecorder {
        attempts: Mutex<Vec<u32>>,
    }

    #[async_trait]
    impl GraphRecorder for FailingRecorder {
        async fn record(&self, record: &NodeRecord) -> Result<(), GraphRecorderError> {
            self.attempts
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(record.seq);
            Err(GraphRecorderError::msg(format!(
                "audit sink is down (seq {})",
                record.seq
            )))
        }
    }

    #[test]
    fn a_recorder_failure_keeps_its_cause_when_it_becomes_a_graph_error() {
        // The wrapping is `#[error(transparent)]` on purpose: an operator reading a failed
        // run must see WHY the audit write failed, not a generic label that buries the cause.
        let error = GraphRecorderError::msg("audit volume is full");
        assert_eq!(
            error.to_string(),
            "graph recorder failure: audit volume is full"
        );
        // The accessor returns the raw payload; the layer-naming prefix is Display's
        // alone, so routing on the message never has to strip presentation text.
        assert_eq!(error.message(), "audit volume is full");
        let wrapped: GraphError = error.into();
        assert!(matches!(wrapped, GraphError::Recorder(_)));
        assert_eq!(
            wrapped.to_string(),
            "graph recorder failure: audit volume is full"
        );
    }

    #[test]
    fn a_session_misuse_surfaces_transparently_as_a_graph_error() {
        // A driver-misuse error is a framework bug; it must reach the caller naming the
        // misuse rather than being flattened into an anonymous "graph error".
        let wrapped: GraphError = GraphSessionError::NotAwaitingResults.into();
        assert!(matches!(wrapped, GraphError::Session(_)));
        assert_eq!(
            wrapped.to_string(),
            "graph session is not awaiting node results"
        );
    }

    #[tokio::test]
    async fn a_recorder_failure_fails_the_run_at_the_failed_write() {
        // Audit-first: with a recorder attached the trail is not optional, so a persistence
        // failure must stop the run rather than let the next node run unaudited.
        let graph = Graph::builder()
            .node(adder("a", 2))
            .node(adder("b", 5))
            .entry("a")
            .edge("a", "b")
            .edge("b", END)
            .build()
            .unwrap();
        let recorder = FailingRecorder {
            attempts: Mutex::new(Vec::new()),
        };
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let outcome = GraphRunner::new()
            .with_recorder(&recorder)
            .run(&mut session)
            .await;
        match outcome {
            GraphOutcome::Failed {
                error: GraphError::Recorder(error),
                state,
            } => {
                assert_eq!(
                    error.to_string(),
                    "graph recorder failure: audit sink is down (seq 1)"
                );
                // `a` ran and folded in; `b` never did, the run died at the failed write.
                assert_eq!(state.value, 2);
                assert_eq!(state.log, vec!["a"]);
            }
            other => panic!("expected Failed(Recorder), got {other:?}"),
        }
        // Exactly one write was attempted: the driver did not keep pushing past the refusal.
        let attempts = recorder
            .attempts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        assert_eq!(attempts, vec![1]);
    }

    #[tokio::test]
    async fn an_in_memory_recorder_keeps_recording_after_its_lock_is_poisoned() {
        // A panic in one writer must not turn the audit sink into a permanent failure for
        // every later record, the recorder recovers the poison instead of unwrapping into
        // a second panic. (The helper thread's panic message on stderr is expected.)
        let recorder = InMemoryGraphRecorder::new();
        std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let _guard = recorder.records.lock().unwrap();
                panic!("a writer panicked while holding the audit lock");
            });
            assert!(
                handle.join().is_err(),
                "the helper thread must have panicked"
            );
        });
        assert!(recorder.records.is_poisoned());

        let record =
            NodeRecord::new(1, 0, "a", crate::graph::NodeRecordKind::Ran).with_note("node `a` ran");
        recorder.record(&record).await.unwrap();
        let kept = recorder.records();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].node, "a");
    }

    #[tokio::test]
    async fn a_default_runner_is_unaudited_and_still_drives_a_run() {
        let graph = Graph::builder()
            .node(adder("a", 4))
            .entry("a")
            .edge("a", END)
            .build()
            .unwrap();
        let runner = GraphRunner::default();
        // `default()` must be the no-recorder runner, not a silently-audited one.
        assert_eq!(
            format!("{runner:?}"),
            "GraphRunner { recording: false, .. }"
        );
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        match runner.run(&mut session).await {
            GraphOutcome::Finished { state } => assert_eq!(state.value, 4),
            other => panic!("expected Finished, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_runner_debug_reports_whether_the_run_is_being_audited() {
        // An unaudited run leaves no trail. The Debug line is how an operator tells the two
        // apart, so it must not claim recording that is not happening, or the reverse.
        let recorder = InMemoryGraphRecorder::new();
        let audited = GraphRunner::new().with_recorder(&recorder);
        assert_eq!(
            format!("{audited:?}"),
            "GraphRunner { recording: true, .. }"
        );

        let graph = Graph::builder()
            .node(adder("a", 1))
            .entry("a")
            .edge("a", END)
            .build()
            .unwrap();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        assert!(matches!(
            audited.run(&mut session).await,
            GraphOutcome::Finished { .. }
        ));
        // The claim is true: the node run and the framework's finish note both landed.
        let records = recorder.records();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].node, "a");
        assert_eq!(records[0].kind, crate::graph::NodeRecordKind::Ran);
        assert_eq!(records[1].kind, crate::graph::NodeRecordKind::Note);

        // And the unaudited runner really writes nothing.
        let unaudited = GraphRunner::new();
        assert_eq!(
            format!("{unaudited:?}"),
            "GraphRunner { recording: false, .. }"
        );
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        assert!(matches!(
            unaudited.run(&mut session).await,
            GraphOutcome::Finished { .. }
        ));
        assert_eq!(recorder.records().len(), 2, "the count is unchanged");
    }

    #[tokio::test]
    async fn the_outcome_debug_names_every_variant_without_dumping_the_state() {
        // The Debug impl is hand-written so an outcome can be logged without requiring
        // `S: Debug`, and so the shared state (which carries whatever the workflow is
        // reasoning over, up to and including untrusted evidence) is never printed.
        let graph = Graph::builder()
            .node(adder("classified_step", 1))
            .entry("classified_step")
            .edge("classified_step", END)
            .build()
            .unwrap();

        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let finished = GraphRunner::new().run(&mut session).await;
        let rendered = format!("{finished:?}");
        assert_eq!(rendered, "Finished { .. }");
        assert!(
            !rendered.contains("classified_step"),
            "the state must not leak through the outcome's Debug: {rendered}"
        );

        // A zero super-step budget stops the run before any node runs.
        let bounds = GraphBounds {
            max_super_steps: 0,
            ..GraphBounds::default()
        };
        let mut session = GraphSession::new(&graph, bounds, start_state());
        let stopped = GraphRunner::new().run(&mut session).await;
        assert_eq!(
            format!("{stopped:?}"),
            "Stopped { reason: SuperStepsExhausted, .. }"
        );

        let gated = Graph::builder()
            .node(adder("act", 1))
            .entry("act")
            .edge("act", END)
            .interrupt_before("act")
            .build()
            .unwrap();
        let mut session = GraphSession::new(&gated, GraphBounds::default(), start_state());
        let interrupted = GraphRunner::new().run(&mut session).await;
        let rendered = format!("{interrupted:?}");
        assert_eq!(rendered, r#"Interrupted { nodes: ["act"], .. }"#);
        assert!(
            !rendered.contains("state"),
            "the checkpoint's state must not leak either: {rendered}"
        );

        let boom = FnNode::new("boom", |_s: Counter| async move {
            Err::<Step, _>(NodeError::msg("kaboom"))
        });
        let broken = Graph::builder()
            .node(boom)
            .entry("boom")
            .edge("boom", END)
            .build()
            .unwrap();
        let mut session = GraphSession::new(&broken, GraphBounds::default(), start_state());
        let failed = GraphRunner::new().run(&mut session).await;
        assert_eq!(
            format!("{failed:?}"),
            r#"Failed { error: NodeFailed { node: "boom", message: "kaboom" }, .. }"#
        );
    }

    #[tokio::test]
    async fn a_router_naming_a_node_that_does_not_exist_fails_the_run_with_that_name() {
        // Conditional targets cannot be validated at build time (the router is code), so a
        // typo'd route has to fail loudly and name the missing node, silently ending the
        // path would look like a successful workflow that never did the work.
        let graph = Graph::builder()
            .node(adder("start", 3))
            .entry("start")
            .conditional("start", |_s: &Counter| vec!["ghost".to_string()])
            .build()
            .unwrap();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let mut events = Vec::new();
        let outcome = GraphRunner::new()
            .run_streamed(&mut session, &mut |event| events.push(event))
            .await;
        match outcome {
            GraphOutcome::Failed {
                error: GraphError::UnknownNode(name),
                state,
            } => {
                assert_eq!(name, "ghost");
                // The state at the failure survives, `start` had already folded in.
                assert_eq!(state.value, 3);
                assert_eq!(state.log, vec!["start"]);
            }
            other => panic!("expected Failed(UnknownNode), got {other:?}"),
        }
        assert!(
            events.iter().any(|e| matches!(
                e,
                GraphEvent::Failed { node, error } if node == "ghost" && error == "unknown node"
            )),
            "a live progress stream must show WHERE the run broke: {events:?}"
        );
    }

    // ---- per-body ceilings: a stuck body cannot outlive every GraphBounds cap ----------

    #[tokio::test]
    async fn a_real_failure_outranks_the_deadline_that_cut_its_neighbour() {
        // Written as a comment beside the code and asserted nowhere, which is the shape this
        // crate keeps finding in other people's work and had just produced in its own.
        //
        // When one body fails and another is cut by the run's deadline in the same wave, the
        // outcome must name the failure. Both readings are defensible in the abstract and only
        // one is useful: "we ran out of time" sends an operator to raise a budget, while the
        // node that actually broke goes unlooked-at. The deadline is a consequence here, not a
        // cause - the run was going to fail anyway.
        let start = FnNode::new("start", |_s: Counter| {
            std::future::ready(Ok(Step {
                delta: 0,
                label: "start".to_string(),
            }))
        });
        let broken = FnNode::new("broken", |_s: Counter| {
            std::future::ready(Err(NodeError::msg("the vendor returned nonsense")))
        });
        let slow = FnNode::new("slow", |_s: Counter| async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            Ok(Step {
                delta: 1,
                label: "slow".to_string(),
            })
        })
        .with_timeout(Duration::from_secs(300));
        let graph = Graph::builder()
            .node(start)
            .node(broken)
            .node(slow)
            .entry("start")
            .fan_out("start", ["broken", "slow"])
            .edge("broken", END)
            .edge("slow", END)
            .build()
            .unwrap();

        let mut session = GraphSession::new(
            &graph,
            GraphBounds::default().with_wall_clock(Duration::from_millis(200)),
            start_state(),
        );
        let outcome = GraphRunner::new().run(&mut session).await;
        match outcome {
            GraphOutcome::Failed {
                error: GraphError::NodeFailed { node, message },
                ..
            } => {
                assert_eq!(node, "broken", "the run must name what broke");
                assert!(
                    message.contains("nonsense"),
                    "and carry its reason, not the deadline's: {message}"
                );
            }
            other => panic!(
                "a real defect must outrank the deadline that cut its neighbour, or the \
                 broken node is never looked at: {other:?}"
            ),
        }
    }

    #[tokio::test]
    async fn a_sibling_that_finished_before_the_deadline_still_reaches_the_trail() {
        // Audit-first, and that has to include the siblings. When the run's deadline cuts one
        // body, the others in that wave may have finished and performed real side effects.
        // The fail-fast path learned this the hard way - it used to discard `outcomes` whole,
        // so a node that really ran left NO durable record while the streamed events showed
        // it finishing - and the wall-clock stop takes the same route, so it inherits the
        // same obligation. Nothing asserted it on this path.
        let start = FnNode::new("start", |_s: Counter| {
            std::future::ready(Ok(Step {
                delta: 0,
                label: "start".to_string(),
            }))
        });
        let quick = FnNode::new("quick", |_s: Counter| {
            std::future::ready(Ok(Step {
                delta: 1,
                label: "quick".to_string(),
            }))
        });
        let slow = FnNode::new("slow", |_s: Counter| async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            Ok(Step {
                delta: 1,
                label: "slow".to_string(),
            })
        })
        .with_timeout(Duration::from_secs(300));
        let graph = Graph::builder()
            .node(start)
            .node(quick)
            .node(slow)
            .entry("start")
            .fan_out("start", ["quick", "slow"])
            .edge("quick", END)
            .edge("slow", END)
            .build()
            .unwrap();

        let recorder = InMemoryGraphRecorder::new();
        let mut session = GraphSession::new(
            &graph,
            GraphBounds::default().with_wall_clock(Duration::from_millis(200)),
            start_state(),
        );
        let outcome = GraphRunner::new()
            .with_recorder(&recorder)
            .run(&mut session)
            .await;
        assert!(
            matches!(
                outcome,
                GraphOutcome::Stopped {
                    reason: GraphStopReason::WallClockExceeded,
                    ..
                }
            ),
            "{outcome:?}"
        );
        let records = recorder.records();
        assert!(
            records
                .iter()
                .any(|r| r.node == "quick" && r.kind == crate::graph::NodeRecordKind::Ran),
            "the sibling that finished must be in the trail, or it performed side effects \
             nothing recorded: {records:?}"
        );
        assert!(
            records
                .iter()
                .any(|r| r.note.as_deref().is_some_and(|n| n.contains("slow"))),
            "and the trail must name the body the deadline cut: {records:?}"
        );
    }

    #[tokio::test]
    async fn a_body_cannot_outlive_the_runs_own_wall_clock() {
        // `wall_clock` is checked BETWEEN super-steps, so a body dispatched just under the
        // ceiling answered only to `Node::timeout` - a different number with no relation to
        // the run's budget. Stock defaults are already 50% over (600s of budget, a 300s
        // node), and node timers compose UPWARD: a retry advertises every attempt, a
        // fallback both bodies, so the overrun grows with nesting instead of shrinking.
        //
        // Each decorator is right about what it owes. The run's remaining budget is the
        // number none of them can know, and it belongs at the point that dispatches.
        let slow = FnNode::new("slow", |_s: Counter| async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            Ok(Step {
                delta: 1,
                label: "slow".to_string(),
            })
        })
        // Honest about what it owes, and far past what the run can afford.
        .with_timeout(Duration::from_secs(300));
        let graph = Graph::builder()
            .node(slow)
            .entry("slow")
            .edge("slow", END)
            .build()
            .unwrap();
        let recorder = InMemoryGraphRecorder::new();
        let mut session = GraphSession::new(
            &graph,
            GraphBounds::default().with_wall_clock(Duration::from_millis(150)),
            start_state(),
        );
        let started = Instant::now();
        let outcome = GraphRunner::new()
            .with_recorder(&recorder)
            .run(&mut session)
            .await;
        let elapsed = started.elapsed();

        // The outcome alone does NOT prove this: without the clamp the body runs to
        // completion and the between-steps check then reports the same stop reason. What
        // separates the two is when it happened, and whether the trail says why.
        assert!(
            matches!(
                outcome,
                GraphOutcome::Stopped {
                    reason: GraphStopReason::WallClockExceeded,
                    ..
                }
            ),
            "a run out of budget is a STOP, not a failing node: {outcome:?}"
        );
        assert!(
            elapsed < Duration::from_secs(6),
            "the run must not outlive its own wall clock by a whole node body: budget was \
             150ms and the body wanted 20s, yet the run took {elapsed:?}"
        );
        let notes: Vec<String> = recorder
            .records()
            .iter()
            .filter_map(|r| r.note.clone())
            .collect();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("wall-clock budget") && n.contains("slow")),
            "the trail must name the body the deadline cut, or an operator sees a run that \
             stopped for no reason it can attribute: {notes:?}"
        );
    }

    #[tokio::test]
    async fn a_body_that_stops_making_progress_fails_at_its_ceiling_with_the_elapse_on_record() {
        // The defect this closes: the wall clock is only checked BETWEEN super-steps, so
        // a body that never returned held the run forever and WallClockExceeded could
        // literally never fire, every GraphBounds ceiling sat behind one stuck await.
        let stall = FnNode::new("stall", |_s: Counter| async {
            std::future::pending::<Result<Step, NodeError>>().await
        })
        .with_timeout(Duration::from_millis(20));
        let graph = Graph::builder()
            .node(stall)
            .entry("stall")
            .edge("stall", END)
            .build()
            .unwrap();
        let recorder = InMemoryGraphRecorder::new();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        let mut events = Vec::new();
        let outcome = GraphRunner::new()
            .with_recorder(&recorder)
            .run_streamed(&mut session, &mut |event| events.push(event))
            .await;
        match outcome {
            GraphOutcome::Failed {
                error: GraphError::NodeFailed { node, message },
                ..
            } => {
                assert_eq!(node, "stall");
                assert_eq!(
                    message, "timed out after 20ms",
                    "the elapse names the ceiling"
                );
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        // The elapse rides the same audited failure path as any other body error: the
        // durable trail and the live stream both name WHERE the run died and why.
        assert!(
            recorder.records().iter().any(|r| {
                r.node == "stall"
                    && r.kind == crate::graph::NodeRecordKind::Failed
                    && r.note
                        .as_deref()
                        .is_some_and(|note| note.contains("timed out"))
            }),
            "records: {:?}",
            recorder.records()
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GraphEvent::Failed { node, error } if node == "stall" && error.contains("timed out")
            )),
            "events: {events:?}"
        );
    }

    #[tokio::test]
    async fn a_slow_body_inside_its_ceiling_is_untouched_by_the_timer() {
        // Guards an inverted or mis-scaled timer: slow is not stuck, and the timer must
        // never turn an honest completion into a fabricated timeout.
        let slow = FnNode::new("slow", |_s: Counter| async {
            tokio::time::sleep(Duration::from_millis(5)).await;
            Ok::<Step, NodeError>(Step {
                delta: 9,
                label: "slow".to_string(),
            })
        })
        .with_timeout(Duration::from_secs(5));
        let graph = Graph::builder()
            .node(slow)
            .entry("slow")
            .edge("slow", END)
            .build()
            .unwrap();
        let mut session = GraphSession::new(&graph, GraphBounds::default(), start_state());
        match GraphRunner::new().run(&mut session).await {
            GraphOutcome::Finished { state } => assert_eq!(state.value, 9),
            other => panic!("expected Finished, got {other:?}"),
        }
    }
}
