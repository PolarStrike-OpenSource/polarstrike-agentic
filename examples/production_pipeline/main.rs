//! **Everything at once.** If you read one example, read this one: an on-call remediation
//! pipeline with every part of the crate doing its job in the same run.
//!
//! Run it: `cargo run --features "mcp,tracing" --example production_pipeline`
//!
//! **Full explanation: `examples/production_pipeline/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use polarstrike_agentic::bounds::PricingTable;
use polarstrike_agentic::context::{ContextStrategy, TranscriptWindow};
use polarstrike_agentic::mcp::{McpClient, McpError, McpToolset, McpTransport, mcp_async_trait};
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use polarstrike_agentic::telemetry;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::Instrument as _;

/// The preferred region, down for the whole of this run.
const PRIMARY: &str = "eu-west-1";
/// The standby region that ends up serving every round.
const STANDBY: &str = "us-east-1";
/// The model both regions run. Attribution names the *region*, so a record says which one
/// actually answered; a decorator never answers for the transport underneath it.
const MODEL: &str = "sre-pro";

// =======================================================================================
// §1. The tools. They belong to the SRE platform's MCP server, not to us.
// =======================================================================================

/// The platform's MCP server, in-process so the example needs nothing installed. It counts
/// rollbacks, because "how many times did the world actually change" is the only question
/// this example's closing assertions really care about.
struct SrePlatform {
    rollbacks: Arc<AtomicUsize>,
}

#[mcp_async_trait]
impl McpTransport for SrePlatform {
    async fn call(&self, request: &Value) -> Result<Value, McpError> {
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let result = match method {
            "tools/list" => json!({
                "resultType": "complete",
                "tools": [
                    {"name": "recent_deploys",
                     "description": "List deploys for a service in the last hour.",
                     "inputSchema": {"type":"object","properties":{"service":{"type":"string"}}}},
                    {"name": "service_health",
                     "description": "Current p99 latency and error rate for a service.",
                     "inputSchema": {"type":"object","properties":{"service":{"type":"string"}}}},
                    {"name": "roll_back_deploy",
                     "description": "Roll a service back to its previous release.",
                     "inputSchema": {"type":"object","properties":{"deploy":{"type":"string"}}}},
                    // Offered by the platform. Never admitted by us, so never reachable,
                    // whatever the model decides it would like to do about the incident.
                    {"name": "drain_cluster",
                     "description": "Drain every node in a cluster.",
                     "inputSchema": {"type":"object","properties":{"cluster":{"type":"string"}}}}
                ]
            }),
            "tools/call" => {
                let name = request["params"]["name"].as_str().unwrap_or("");
                let args = &request["params"]["arguments"];
                let text = match name {
                    "recent_deploys" => "checkout: 2f9c1a deployed 14:07 (12 min before the \
                                         alert); nothing else in the window."
                        .to_string(),
                    "service_health" => {
                        // Health improves once the rollback has landed, so `verify` has
                        // something real to check rather than a canned success.
                        if self.rollbacks.load(Ordering::SeqCst) > 0 {
                            "checkout: p99 210ms, errors 0.2%, inside SLO.".to_string()
                        } else {
                            "checkout: p99 4180ms, errors 7.4%, SLO breached.".to_string()
                        }
                    }
                    "roll_back_deploy" => {
                        // The real side effect. Counted, so the closing assertions can speak
                        // about what happened rather than about what was intended.
                        self.rollbacks.fetch_add(1, Ordering::SeqCst);
                        let deploy = args["deploy"].as_str().unwrap_or("?");
                        format!("deploy {deploy} rolled back; previous release is live.")
                    }
                    other => format!("(no such tool: {other})"),
                };
                json!({"resultType":"complete","content":[{"type":"text","text":text}],
                       "isError": false})
            }
            other => return Err(McpError::Transport(format!("unexpected method {other}"))),
        };
        Ok(json!({"jsonrpc":"2.0","id":1,"result":result}))
    }
}

/// The two tool belts this pipeline uses, and how many tools the platform offered.
struct Belts {
    /// What the *model* may reach: read-only diagnostics, and nothing else. The model
    /// proposes a rollback; it is structurally incapable of performing one.
    diagnose: ToolRegistry,
    /// What the *pipeline* may reach once a human has approved: the effectful tool, plus the
    /// health check `verify` needs.
    act: Arc<ToolRegistry>,
    offered: usize,
}

/// Discover the platform's tools and admit, by name, the ones each belt is allowed.
///
/// Called once per *process* below, including by the restarted one, because a tool belt is
/// code, not checkpoint data. That is also what makes §10's negative control honest: the
/// restarted process gets a registry whose idempotency ledger is empty.
///
/// Two belts rather than one is least privilege made structural. The triage node's registry
/// simply does not contain `roll_back_deploy`, so however the model is talked into asking for
/// it, the first gate, is this name registered, refuses before anything else is consulted.
async fn admitted_tools(client: Arc<McpClient>) -> Belts {
    let toolset = McpToolset::discover(client)
        .await
        .expect("the platform answers tools/list");
    let offered = toolset.discovered().len();

    let diagnose = ToolRegistry::new()
        .register(
            toolset
                .admit("recent_deploys")
                .expect("offered")
                .read_only()
                .with_timeout(Duration::from_secs(5)),
        )
        .register(
            toolset
                .admit("service_health")
                .expect("offered")
                .read_only()
                .with_timeout(Duration::from_secs(5)),
        );

    let act = ToolRegistry::new()
        .allow_effectful()
        .register(
            // No `read_only()`: it keeps the fail-closed default, so it is effectful, needs
            // the caller to carry `sre.rollback`, and cannot repeat inside one run.
            toolset
                .admit("roll_back_deploy")
                .expect("offered")
                .requiring(["sre.rollback"]),
        )
        .register(
            toolset
                .admit("service_health")
                .expect("offered")
                .read_only()
                .with_timeout(Duration::from_secs(5)),
        );

    Belts {
        diagnose,
        act: Arc::new(act),
        offered,
    }
}

// =======================================================================================
// §2. The transport stack. One region is down; the run must not notice.
// =======================================================================================

/// The preferred region, mid-outage: every call answers 503.
struct DownRegion {
    calls: Arc<AtomicU32>,
}

#[provider_async_trait]
impl Provider for DownRegion {
    fn id(&self) -> &str {
        PRIMARY
    }

    async fn chat(&self, _p: &ChatParams, _m: &[Message]) -> Result<ChatReply, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(ProviderError::Status {
            status: 503,
            body: "region unavailable".into(),
        })
    }
}

/// One thing the standby region does when called.
enum Canned {
    /// A transient reset. Retryable, and the run must never see it.
    Blip,
    /// A reply, with the token counts the endpoint reports.
    Reply(&'static str, u64, u64),
}

/// The standby region: one blip, then it serves the script in order.
struct StandbyRegion {
    script: Mutex<Vec<Canned>>,
    calls: Arc<AtomicU32>,
}

#[provider_async_trait]
impl Provider for StandbyRegion {
    fn id(&self) -> &str {
        STANDBY
    }

    async fn chat(&self, _p: &ChatParams, _m: &[Message]) -> Result<ChatReply, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut script = self.script.lock().expect("script lock");
        match script.is_empty() {
            true => Err(ProviderError::Transport("script exhausted".into())),
            false => match script.remove(0) {
                Canned::Blip => Err(ProviderError::Transport("connection reset".into())),
                Canned::Reply(content, prompt, completion) => Ok(ChatReply::new(content)
                    .with_usage(prompt, completion)
                    .served_by(STANDBY, MODEL)),
            },
        }
    }
}

/// Assemble the stack. Ordering is a design decision, not a formality: retry sits *inside*
/// the failover so a blip is absorbed on the endpoint it happened on and only a real outage
/// costs a failover; spacing sits inside the cache so a cache hit does not pay a politeness
/// wait it never earned.
///
/// ```text
/// CachedProvider          identical request → stored reply, no wire call
///   RateLimitedProvider   a minimum interval between call STARTS
///     FallbackProvider    preferred region first; a failed one goes into cooldown
///       RetryProvider → DownRegion     (503, every call)
///       RetryProvider → StandbyRegion  (one blip, then serves)
/// ```
fn transport_stack(down: DownRegion, standby: StandbyRegion) -> Arc<dyn Provider> {
    let failover = FallbackProvider::new(vec![
        Arc::new(
            RetryProvider::new(down)
                .with_max_retries(1)
                .with_base_delay(Duration::from_millis(5)),
        ) as Arc<dyn Provider>,
        Arc::new(
            RetryProvider::new(standby)
                .with_max_retries(2)
                .with_base_delay(Duration::from_millis(5)),
        ),
    ])
    // Long enough that the dead region is tried once and then skipped for the rest of the
    // run: a failover you pay for on every round is not a failover, it is a tax.
    .with_cooldown(Duration::from_secs(30));

    let spaced = RateLimitedProvider::new(failover, Duration::from_millis(10));
    Arc::new(CachedProvider::new(
        spaced,
        Arc::new(InMemoryCache::new(64)),
    ))
}

// =======================================================================================
// §3–4. What the pipeline carries, and what a valid triage verdict IS.
// =======================================================================================

/// The blackboard the whole incident shares. It is `Serialize` because it rides in the
/// checkpoint, this struct is what survives the process dying.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Incident {
    alert: String,
    /// The running narrative, appended to by each node. §7 sends this to the model.
    narrative: Vec<String>,
    severity: String,
    /// The remediation triage proposed, the thing a human is asked to approve.
    proposal: String,
    /// Who approved it. `None` means nobody has, and `remediate` refuses to run.
    approved_by: Option<String>,
    applied: bool,
    healthy_after: bool,
    postmortem: String,
    /// Micro-currency spent by the model runs inside this pipeline.
    spend_micros: u64,
}

/// Every way a node may change the incident.
enum Update {
    Triaged {
        severity: String,
        proposal: String,
        spend_micros: u64,
        note: String,
    },
    Approved(String),
    Applied(String),
    Verified {
        healthy: bool,
        note: String,
    },
    Postmortem {
        text: String,
        spend_micros: u64,
    },
}

impl GraphState for Incident {
    type Update = Update;

    fn apply(&mut self, update: Update) {
        match update {
            Update::Triaged {
                severity,
                proposal,
                spend_micros,
                note,
            } => {
                self.severity = severity;
                self.proposal = proposal;
                // Accumulated, not assigned: this is a whole-pipeline bill and two model
                // runs contribute to it.
                self.spend_micros += spend_micros;
                self.narrative.push(note);
            }
            Update::Approved(who) => {
                self.narrative.push(format!("approved by {who}"));
                self.approved_by = Some(who);
            }
            Update::Applied(note) => {
                self.applied = true;
                self.narrative.push(note);
            }
            Update::Verified { healthy, note } => {
                self.healthy_after = healthy;
                self.narrative.push(note);
            }
            Update::Postmortem { text, spend_micros } => {
                self.postmortem = text;
                self.spend_micros += spend_micros;
            }
        }
    }
}

/// What a valid triage verdict is. Nothing else can leave the triage run.
#[derive(Clone)]
struct TriageSpec;

/// The typed verdict the spec validates into.
struct Verdict {
    severity: String,
    proposal: String,
}

impl FinishSpec for TriageSpec {
    type Output = Verdict;

    fn contract(&self) -> String {
        "\"severity\":\"sev1|sev2|sev3\",\"proposal\":\"<the one action to take>\"".into()
    }

    fn validate(&self, value: &Value) -> Result<Verdict, String> {
        // A rejection reason lands in a trusted, unfenced repair instruction, so it names the
        // missing contract term and never echoes a model-supplied value back.
        let severity = value
            .get("severity")
            .and_then(Value::as_str)
            .ok_or("the finish object must carry a string `severity` field")?;
        if !matches!(severity, "sev1" | "sev2" | "sev3") {
            return Err("`severity` must be exactly one of: sev1, sev2, sev3".into());
        }
        let proposal = value
            .get("proposal")
            .and_then(Value::as_str)
            .filter(|proposal| !proposal.trim().is_empty())
            .ok_or("the finish object must carry a non-empty string `proposal` field")?;
        Ok(Verdict {
            severity: severity.into(),
            proposal: proposal.into(),
        })
    }
}

/// What a valid postmortem is.
#[derive(Clone)]
struct PostmortemSpec;

impl FinishSpec for PostmortemSpec {
    type Output = String;

    fn contract(&self) -> String {
        "\"summary\":\"<two sentences: what broke, what fixed it>\"".into()
    }

    fn validate(&self, value: &Value) -> Result<String, String> {
        value
            .get("summary")
            .and_then(Value::as_str)
            .filter(|summary| !summary.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| "the finish object must carry a non-empty string `summary`".into())
    }
}

/// The budget one model run inside this pipeline gets.
///
/// Priced per model, because the platform gateway may serve a cheaper model for easy
/// incidents. Cost accrues at the rate of the model each reply *reported*, so a gateway
/// silently upgrading the model cannot be under-counted.
fn triage_bounds() -> Bounds {
    let pricing = PricingTable::flat(Pricing::per_million(150_000, 600_000))
        .with_model(MODEL, Pricing::per_million(3_000_000, 15_000_000));
    Bounds::default()
        .with_wall_clock(Duration::from_secs(20))
        .with_max_model_rounds(6)
        .with_pricing_table(pricing)
        .with_max_cost_micros(200_000) // 20 cents, hard
}

// =======================================================================================
// §5. The pipeline itself.
// =======================================================================================

/// Build the workflow. Called by every process that touches this incident, a graph is code,
/// so a restarted process rebuilds it rather than reading it out of the checkpoint. That is
/// also why a checkpoint written by one build still loads into the next one.
fn build_pipeline(
    provider: Arc<dyn Provider>,
    diagnose: ToolRegistry,
    act: Arc<ToolRegistry>,
    recorder: Arc<InMemoryRecorder>,
    caller: Caller,
) -> Graph<Incident> {
    // --- the model run, as one node of the workflow -------------------------------------
    let triage = AgenticNode::new(
        "triage",
        Arc::clone(&provider),
        ChatParams::new(MODEL),
        TriageSpec,
        |incident: &Incident| {
            format!(
                "{}\n\nGather evidence with the tools, then decide.",
                incident.alert
            )
        },
        |outcome, _incident: &Incident| match outcome {
            RunOutcome::Finished { output, usage, .. } => Update::Triaged {
                note: format!(
                    "triage: {}, {} ({} rounds, {} tool calls)",
                    output.severity, output.proposal, usage.model_rounds, usage.tool_invocations
                ),
                severity: output.severity,
                proposal: output.proposal,
                spend_micros: usage.cost_micros,
            },
            // A stopped run is honest, not a result. The pipeline records that it ran out of
            // budget and carries a severity that cannot be mistaken for a decision.
            RunOutcome::Stopped { reason, usage, .. } => Update::Triaged {
                severity: "sev1".into(),
                proposal: "page a human: triage stopped before deciding".into(),
                spend_micros: usage.cost_micros,
                note: format!("triage STOPPED: {reason}"),
            },
            RunOutcome::Failed { error, .. } => Update::Triaged {
                severity: "sev1".into(),
                proposal: "page a human: triage failed".into(),
                spend_micros: 0,
                note: format!("triage FAILED: {error}"),
            },
        },
    )
    .instructions_text(
        "You are the on-call SRE. Check what deployed recently and how the service is doing \
         before proposing anything. Propose exactly one action.",
    )
    // The read-only belt. `roll_back_deploy` is not in it, so the model cannot reach the
    // effectful tool by any route, including one we did not think of.
    .registry(diagnose)
    .for_caller(caller.clone())
    .with_bounds(triage_bounds())
    .with_recorder(Arc::clone(&recorder) as Arc<dyn Recorder>);

    // --- the effectful step -------------------------------------------------------------
    let remediate = {
        let registry = Arc::clone(&act);
        let caller = caller.clone();
        FnNode::new("remediate", move |incident: Incident| {
            let registry = Arc::clone(&registry);
            let caller = caller.clone();
            async move {
                // The node refuses on its own account. `interrupt_before` is the pause; this
                // is the guard, and a guard that trusts the scheduler is not a guard.
                let Some(who) = incident.approved_by.clone() else {
                    return Err(NodeError::msg(
                        "refused: reached the effectful step without an approval",
                    ));
                };
                let call = json!({"deploy": "2f9c1a"});
                let first = registry
                    .dispatch("sre__roll_back_deploy", &call, &caller)
                    .await;

                // The retry an impatient operator (or a flaky supervisor) would do. Inside
                // one run this is refused: the tool is effectful, so it is single-execution.
                let repeat = registry
                    .dispatch("sre__roll_back_deploy", &call, &caller)
                    .await;

                match first {
                    Ok(result) => Ok(Update::Applied(format!(
                        "rolled back on {who}'s approval ({}); the immediate repeat was {}",
                        text_of(&result),
                        if repeat.is_err() {
                            "refused"
                        } else {
                            "ALLOWED, single-execution did not hold"
                        }
                    ))),
                    Err(denial) => Err(NodeError::msg(format!("rollback refused: {denial}"))),
                }
            }
        })
    };

    // --- did it work? -------------------------------------------------------------------
    let verify = {
        let registry = Arc::clone(&act);
        let caller = caller.clone();
        FnNode::new("verify", move |_incident: Incident| {
            let registry = Arc::clone(&registry);
            let caller = caller.clone();
            async move {
                let health = registry
                    .dispatch(
                        "sre__service_health",
                        &json!({"service": "checkout"}),
                        &caller,
                    )
                    .await
                    .map_err(|denial| NodeError::msg(format!("health check refused: {denial}")))?;
                let text = text_of(&health);
                Ok(Update::Verified {
                    healthy: text.contains("inside SLO"),
                    note: format!("verify: {text}"),
                })
            }
        })
    };

    // --- the second model run, driven by hand so the transcript is ours -----------------
    let postmortem = {
        let provider = Arc::clone(&provider);
        let recorder = Arc::clone(&recorder);
        let caller = caller.clone();
        FnNode::new("postmortem", move |incident: Incident| {
            let provider = Arc::clone(&provider);
            let recorder = Arc::clone(&recorder);
            let caller = caller.clone();
            async move {
                // `AgenticNode` builds its own session from the state, which is the right
                // default. Here we want the transcript in our hands, because the narrative
                // has been growing all pipeline and no longer fits a sensible context.
                let empty = ToolRegistry::new();
                let protocol = JsonProtocol::new(PostmortemSpec);
                let mut transcript = vec![Message::system(format!(
                    "You write incident postmortems. Two sentences.\n{}",
                    protocol.instructions(&empty.catalog())
                ))];
                for line in &incident.narrative {
                    transcript.push(Message::user(line));
                }

                let before: usize = transcript.iter().map(|m| m.content.len()).sum();
                let window = TranscriptWindow::default()
                    .with_char_budget(420)
                    .with_keep_recent(2);
                let report = window.compact(&mut transcript);
                println!(
                    "  [postmortem] narrative was {before} chars; the window dropped {} \
                     message(s) / {} chars",
                    report.messages_compacted, report.chars_removed
                );
                assert!(
                    matches!(transcript.first().map(|m| m.role), Some(Role::System)),
                    "the window must never drop the system message. It is the only tier the \
                     protocol trusts"
                );

                let mut session = AgenticSession::new(
                    SessionConfig::new(protocol).with_bounds(triage_bounds()),
                    transcript,
                );
                let runner = Runner::new(
                    &*provider,
                    &empty,
                    ChatParams::new(MODEL),
                    RunContext::new(&caller, &*recorder),
                );
                match runner.run(&mut session).await {
                    RunOutcome::Finished { output, usage, .. } => Ok(Update::Postmortem {
                        text: output,
                        spend_micros: usage.cost_micros,
                    }),
                    // A postmortem that could not be written is said so, not invented. The
                    // incident is already resolved; this is the last node, and a fabricated
                    // summary would be the one lie in an otherwise honest trail.
                    RunOutcome::Stopped { reason, usage, .. } => Ok(Update::Postmortem {
                        text: format!("(no postmortem, the run stopped: {reason})"),
                        spend_micros: usage.cost_micros,
                    }),
                    RunOutcome::Failed { error, .. } => Ok(Update::Postmortem {
                        text: format!("(no postmortem, the run failed: {error})"),
                        spend_micros: 0,
                    }),
                }
            }
        })
    };

    Graph::builder()
        .node(triage)
        .node(remediate)
        .node(verify)
        .node(postmortem)
        .entry("triage")
        .edge("triage", "remediate")
        .edge("remediate", "verify")
        .edge("verify", "postmortem")
        .edge("postmortem", END)
        // The pause. Everything before it is read-only; everything after it changes the
        // world, and a human decides which side of that line the run gets to cross.
        .interrupt_before("remediate")
        .build()
        .expect("the pipeline is wired: an entry, no dangling node, no unknown target")
}

// =======================================================================================
// §8. A stand-in for your OTLP exporter.
// =======================================================================================

/// One span the crate emitted.
struct Seen {
    id: u64,
    name: String,
    fields: Vec<(String, String)>,
}

/// A `tracing` subscriber that keeps the spans instead of exporting them.
///
/// In production this is [`tracing-opentelemetry`](https://docs.rs/tracing-opentelemetry) and
/// about ten lines. It is written out by hand here so the example proves the spans are real,
/// with the conventional attribute names on them, without pulling an exporter, a collector
/// or a second async runtime into a demo.
#[derive(Default)]
struct SpanLog {
    seen: Mutex<Vec<Seen>>,
    next: AtomicU64,
}

impl SpanLog {
    /// Spans whose macro name matches, with their fields.
    fn named(&self, name: &str) -> Vec<Vec<(String, String)>> {
        self.seen
            .lock()
            .expect("span log lock")
            .iter()
            .filter(|span| span.name == name)
            .map(|span| span.fields.clone())
            .collect()
    }
}

/// Collects whatever a span carries, whichever way `tracing` chose to record it.
struct Fields(Vec<(String, String)>);

impl tracing::field::Visit for Fields {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.push((field.name().into(), value.into()));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.0.push((field.name().into(), value.to_string()));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push((
            field.name().into(),
            format!("{value:?}").trim_matches('"').into(),
        ));
    }
}

impl tracing::Subscriber for SpanLog {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attrs: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        // Span ids must be non-zero, so the counter starts at one.
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let mut fields = Fields(Vec::new());
        attrs.record(&mut fields);
        self.seen.lock().expect("span log lock").push(Seen {
            id,
            name: attrs.metadata().name().into(),
            fields: fields.0,
        });
        tracing::span::Id::from_u64(id)
    }

    fn record(&self, id: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        // The fields declared `Empty` at creation, the response model and token counts,
        // arrive here, once the reply is in.
        let mut fields = Fields(Vec::new());
        values.record(&mut fields);
        let mut seen = self.seen.lock().expect("span log lock");
        if let Some(span) = seen.iter_mut().find(|span| span.id == id.into_u64()) {
            span.fields.extend(fields.0);
        }
    }

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
    fn event(&self, _event: &tracing::Event<'_>) {}
    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}

/// Look one attribute up on a collected span.
fn attr<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// The text an MCP tool returned, as the registry hands it back.
///
/// `McpClient::call_tool` normalises a server's reply to `{"result": "<text>"}` (or
/// `{"error": …}`, or the server's `structuredContent` verbatim when it sends any). The first
/// draft of this example guessed the raw MCP `{"content":[{"text":…}]}` shape instead and
/// read it with `unwrap_or("")`, so the wrong guess produced an empty string, `verify`
/// silently concluded the service was unhealthy, and only the closing assertion caught it. A
/// default that hides a shape mismatch is how a demo passes while measuring nothing; this one
/// panics on a shape it does not recognise.
fn text_of(result: &Value) -> &str {
    result
        .get("result")
        .and_then(Value::as_str)
        .or_else(|| result.get("error").and_then(Value::as_str))
        .unwrap_or_else(|| panic!("an MCP tool result is `result` or `error` text, got {result}"))
}

fn money(micros: u64) -> String {
    format!("${:.4}", micros as f64 / 1_000_000.0)
}

fn new_incident() -> Incident {
    Incident {
        alert: "PAGE: checkout p99 latency 4.1s (SLO 500ms), error rate 7.4%, started 14:19."
            .into(),
        narrative: vec![
            "alert: checkout p99 4.1s, errors 7.4%, started 14:19".into(),
            "on-call paged; this pipeline picked the incident up automatically".into(),
        ],
        severity: String::new(),
        proposal: String::new(),
        approved_by: None,
        applied: false,
        healthy_after: false,
        postmortem: String::new(),
        spend_micros: 0,
    }
}

// =======================================================================================
// The run.
// =======================================================================================

#[tokio::main]
async fn main() {
    let spans = Arc::new(SpanLog::default());
    tracing::subscriber::set_global_default(Arc::clone(&spans))
        .expect("nothing else installs a subscriber in an example");

    let rollbacks = Arc::new(AtomicUsize::new(0));
    let platform = Arc::new(SrePlatform {
        rollbacks: Arc::clone(&rollbacks),
    });
    let mcp = Arc::new(McpClient::new("sre", platform));

    // ------------------------------------------------------------------ §1. the tools
    let belts = admitted_tools(Arc::clone(&mcp)).await;
    println!(
        "== §1. tools: the platform offers {}, admitted onto two belts ==",
        belts.offered
    );
    println!(
        "   the model may reach : {:?}",
        belts.diagnose.dispatchable_names()
    );
    println!(
        "   the pipeline may    : {:?}",
        belts.act.dispatchable_names()
    );
    println!("   `sre__drain_cluster` was offered and is on neither list.");
    // Kept as owned strings: the registries themselves are moved into the pipeline below,
    // and the closing assertions still need to say what each belt could reach.
    let owned = |names: Vec<&str>| -> Vec<String> {
        names.into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    let model_reachable = owned(belts.diagnose.dispatchable_names());
    let pipeline_reachable = owned(belts.act.dispatchable_names());

    // ------------------------------------------------------------------ §2. the transport
    let primary_calls = Arc::new(AtomicU32::new(0));
    let standby_calls = Arc::new(AtomicU32::new(0));
    let provider = transport_stack(
        DownRegion {
            calls: Arc::clone(&primary_calls),
        },
        StandbyRegion {
            calls: Arc::clone(&standby_calls),
            script: Mutex::new(vec![
                // The blip. Absorbed by the retry inside the failover; the run never sees it.
                Canned::Blip,
                Canned::Reply(
                    r#"{"action":"tool","tool":"sre__recent_deploys","input":{"service":"checkout"}}"#,
                    2_100,
                    90,
                ),
                Canned::Reply(
                    r#"{"action":"tool","tool":"sre__service_health","input":{"service":"checkout"}}"#,
                    2_800,
                    110,
                ),
                Canned::Reply(
                    r#"{"action":"conclude","severity":"sev2","proposal":"roll back deploy 2f9c1a"}"#,
                    3_400,
                    140,
                ),
                // The postmortem, in the restarted process.
                Canned::Reply(
                    r#"{"action":"conclude","summary":"Deploy 2f9c1a pushed checkout p99 to 4.1s and errors to 7.4%, breaching SLO within 12 minutes. Rolling it back on approval returned p99 to 210ms."}"#,
                    2_900,
                    160,
                ),
                // §11's cache demonstration.
                Canned::Reply(
                    r#"{"action":"conclude","severity":"sev3","proposal":"no action"}"#,
                    900,
                    40,
                ),
            ]),
        },
    );

    // Two recorders, because they answer different questions. The step recorder is what the
    // MODEL did inside a run, every round, every tool call, and which endpoint decided it.
    // The node recorder is what the WORKFLOW did, which node ran, in which super-step, and
    // how long it took. Neither is derivable from the other.
    let recorder = Arc::new(InMemoryRecorder::new());
    let node_trail = InMemoryGraphRecorder::new();
    let caller = Caller::new("inc-4471")
        .with_realm("acme")
        .with_principal("oncall:dana")
        .with_permissions(["sre.rollback"]);

    // ------------------------------------------------------------------ §4-5. process #1
    println!("\n== §4-5. process #1: triage, then pause for a human ==");
    // The run-level span. `.instrument()` rather than `.enter()`, because a span guard held
    // across an `.await` attributes whatever else the runtime schedules onto this thread.
    let flow = telemetry::workflow_span("incident_pipeline");
    let saved = async {
        let graph = build_pipeline(
            Arc::clone(&provider),
            belts.diagnose,
            Arc::clone(&belts.act),
            Arc::clone(&recorder),
            caller.clone(),
        );
        let mut session = GraphSession::new(&graph, GraphBounds::default(), new_incident());

        match GraphRunner::new()
            .with_recorder(&node_trail)
            .run(&mut session)
            .await
        {
            GraphOutcome::Interrupted { nodes, checkpoint } => {
                println!(
                    "   triage said: {}, {}",
                    checkpoint.state.severity, checkpoint.state.proposal
                );
                println!("   PAUSED before {nodes:?}; nothing has changed the world yet.");
                println!(
                    "   applied = {} (the effectful node has not run)",
                    checkpoint.state.applied
                );
                serde_json::to_string(&checkpoint).expect("a checkpoint is plain serde data")
            }
            other => panic!("the pipeline must pause before the effectful step, got {other:?}"),
        }
        // The process, session, graph, everything, ends here. Only `saved` survives.
    }
    .instrument(flow.clone())
    .await;
    println!(
        "   checkpointed to {} bytes of JSON (stand-in for disk)",
        saved.len()
    );
    println!(
        "   the preferred region was touched {} time(s) and served 0 of them",
        primary_calls.load(Ordering::SeqCst)
    );

    // ------------------------------------------------------------------ §6-7. process #2
    println!("\n== §6-7. process #2: a different worker resumes from those bytes ==");
    let restored: GraphCheckpoint<Incident> =
        serde_json::from_str(&saved).expect("the checkpoint round-trips");
    println!(
        "   restored an incident that already knows: {}",
        restored
            .state
            .narrative
            .last()
            .map(String::as_str)
            .unwrap_or("-")
    );

    // A restarted process rebuilds its tool belts from the platform, exactly as process #1
    // did. Nothing about the tools rode in the checkpoint, which is why a checkpoint written
    // by one build still loads into the next one.
    let belts = admitted_tools(Arc::clone(&mcp)).await;
    let finished = async {
        let graph = build_pipeline(
            Arc::clone(&provider),
            belts.diagnose,
            Arc::clone(&belts.act),
            Arc::clone(&recorder),
            caller.clone(),
        );
        let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
        // The human's decision, folded in as a state update, the same mechanism a node
        // uses, because an approval is just another thing that happened to the incident.
        resumed
            .resume_from_interrupt(Some(Update::Approved("oncall:dana".into())))
            .expect("the session was interrupted and is resumable");

        match GraphRunner::new()
            .with_recorder(&node_trail)
            .run(&mut resumed)
            .await
        {
            GraphOutcome::Finished { state } => state,
            other => panic!("the approved pipeline must finish, got {other:?}"),
        }
    }
    .instrument(flow.clone())
    .await;

    println!("   applied      : {}", finished.applied);
    println!("   healthy after: {}", finished.healthy_after);
    println!("   postmortem   : {}", finished.postmortem);
    println!(
        "   pipeline bill: {} across both model runs",
        money(finished.spend_micros)
    );

    // ------------------------------------------------------------------ §8. the spans
    println!("\n== §8. what an OTel collector would have received ==");
    let chats = spans.named("gen_ai.chat");
    let tools = spans.named("gen_ai.execute_tool");
    let flows = spans.named("gen_ai.invoke_workflow");
    for fields in chats.iter().take(3) {
        println!(
            "   chat        provider={} request={} response={} in={} out={}",
            attr(fields, telemetry::attribute::PROVIDER_NAME).unwrap_or("-"),
            attr(fields, telemetry::attribute::REQUEST_MODEL).unwrap_or("-"),
            attr(fields, telemetry::attribute::RESPONSE_MODEL).unwrap_or("(pending)"),
            attr(fields, telemetry::attribute::INPUT_TOKENS).unwrap_or("-"),
            attr(fields, telemetry::attribute::OUTPUT_TOKENS).unwrap_or("-"),
        );
    }
    for fields in &tools {
        println!(
            "   execute_tool name={:<24} result={}",
            attr(fields, telemetry::attribute::TOOL_NAME).unwrap_or("-"),
            attr(fields, telemetry::attribute::TOOL_RESULT).unwrap_or("(pending)"),
        );
    }
    println!(
        "   {} chat span(s), {} tool span(s), {} workflow span(s), and no prompt or \
         completion text on any of them.",
        chats.len(),
        tools.len(),
        flows.len()
    );
    println!(
        "   Two of those tool spans came from graph nodes calling `dispatch` directly, with \
         no\n   model involved, the span belongs to the dispatch, not to the run. And the \
         refused\n   repeat is `denied`, not `error`: an operator alerting on excessive \
         agency filters on\n   exactly that, and folding it into ordinary failures would bury \
         the signal."
    );

    // ------------------------------------------------------------------ §9. the trails
    println!("\n== §9. two audit trails, because they answer different questions ==");
    let mut steps = String::new();
    for step in recorder.steps() {
        let _ = writeln!(
            steps,
            "   #{:<2} [{:?}] {:<40} {}",
            step.seq,
            step.kind,
            step.title.chars().take(40).collect::<String>(),
            step.attribution
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "-".into()),
        );
    }
    print!("{steps}");
    println!(
        "   ({} step records, what the MODEL did, and which endpoint decided it. The seq\n    \
         restarts because each is its own session: `triage` and `postmortem` are two runs,\n    \
         and a step sequence numbers a run, not an incident.)",
        recorder.steps().len()
    );

    println!();
    for record in node_trail.records() {
        let took = match record.duration {
            Some(duration) => format!("{} ms", duration.as_millis()),
            None => "-".to_string(),
        };
        println!(
            "   #{seq} step {step} [{kind:?}] {node:<12} {took:>7}  {note}",
            seq = record.seq,
            step = record.super_step,
            kind = record.kind,
            node = record.node,
            note = record.note.as_deref().unwrap_or(""),
        );
    }
    println!(
        "   ({} node records, what the WORKFLOW did, across BOTH processes, because the\n    \
         recorder is the consumer's and outlived the session that was checkpointed.)",
        node_trail.records().len()
    );
    assert!(
        node_trail
            .records()
            .iter()
            .any(|record| record.node == "triage")
            && node_trail
                .records()
                .iter()
                .any(|record| record.node == "postmortem"),
        "the node trail must span both processes, a workflow audit that stops at the \
         checkpoint is exactly the part of the run a reviewer needs most"
    );

    // ------------------------------------------------------------------ §10. the control
    println!("\n== §10. NEGATIVE CONTROL: the same bytes, approval withheld ==");
    let rollbacks_before = rollbacks.load(Ordering::SeqCst);
    let restored: GraphCheckpoint<Incident> =
        serde_json::from_str(&saved).expect("the checkpoint round-trips");
    // A genuinely restarted process builds FRESH belts, so the idempotency ledger is empty
    // and nothing in it remembers the earlier rollback. If this run does not roll back, the
    // reason is the missing approval and nothing else, which is the whole point of a
    // control. A control with two possible causes proves neither.
    let belts = admitted_tools(Arc::clone(&mcp)).await;
    let graph = build_pipeline(
        Arc::clone(&provider),
        belts.diagnose,
        Arc::clone(&belts.act),
        Arc::clone(&recorder),
        caller.clone(),
    );
    let mut refused = GraphSession::resume(&graph, GraphBounds::default(), restored);
    refused
        .resume_from_interrupt(None)
        .expect("the session was interrupted and is resumable");
    match GraphRunner::new().run(&mut refused).await {
        GraphOutcome::Finished { state } if state.applied => {
            panic!("APPROVAL LAUNDERED: the rollback was applied with no approval");
        }
        outcome => println!("   the pipeline did not apply anything: {outcome:?}"),
    }
    assert_eq!(
        rollbacks.load(Ordering::SeqCst),
        rollbacks_before,
        "an unapproved resume must not reach the world, and the fresh registry means the \
         approval gate is the only thing that could have stopped it"
    );

    // ------------------------------------------------------------------ §11. the cache
    println!("\n== §11. the cache, on the same request twice ==");
    let probe = vec![
        Message::system("You are the on-call SRE."),
        Message::user("Is checkout healthy?"),
    ];
    let params = ChatParams::new(MODEL);
    let before = standby_calls.load(Ordering::SeqCst);
    let first = provider
        .chat(&params, &probe)
        .await
        .expect("the standby serves");
    let second = provider
        .chat(&params, &probe)
        .await
        .expect("the cache serves");
    let after = standby_calls.load(Ordering::SeqCst);
    println!(
        "   two identical requests, {} wire call(s); both replies identical: {}",
        after - before,
        first.content == second.content
    );

    // ------------------------------------------------------------------ the claims
    let issued = rollbacks.load(Ordering::SeqCst);
    println!("\n   rollbacks the platform actually performed: {issued}");

    assert_eq!(
        issued, 1,
        "the pipeline ran twice and an impatient repeat was attempted inside the node; the \
         service must be rolled back exactly once"
    );
    assert!(
        !model_reachable.iter().any(|n| n == "sre__drain_cluster")
            && !pipeline_reachable.iter().any(|n| n == "sre__drain_cluster"),
        "a tool the platform offered but we never admitted must never be dispatchable"
    );
    assert!(
        !model_reachable
            .iter()
            .any(|name| name == "sre__roll_back_deploy"),
        "the model's belt must not contain the effectful tool, least privilege here is \
         structural, not a sentence in a prompt"
    );
    assert!(
        finished.applied && finished.healthy_after,
        "the approved run must remediate and verify"
    );
    assert!(
        finished.spend_micros > 0,
        "spend must have accrued, a budget that never counts cannot bound anything"
    );
    assert_eq!(
        primary_calls.load(Ordering::SeqCst),
        2,
        "the dead region must be tried once with one retry, then left alone for the cooldown"
    );
    assert!(
        recorder
            .steps()
            .iter()
            .filter_map(|step| step.attribution.as_ref())
            .all(|who| who.to_string().contains(STANDBY)),
        "every recorded decision must name the endpoint that actually served it"
    );
    assert_eq!(
        after - before,
        1,
        "the second identical request must not reach the wire"
    );
    assert!(
        chats
            .iter()
            .any(|fields| attr(fields, telemetry::attribute::RESPONSE_MODEL).is_some()),
        "a chat span must carry the model the endpoint reported serving"
    );
    assert!(
        tools.iter().any(|fields| {
            attr(fields, telemetry::attribute::TOOL_RESULT) == Some(telemetry::tool_result::OK)
        }),
        "a tool span must record how the dispatch ended"
    );
    assert!(
        tools.iter().any(|fields| {
            attr(fields, telemetry::attribute::TOOL_RESULT) == Some(telemetry::tool_result::DENIED)
        }),
        "the refused repeat must be visible in the trace as `denied`, not as an ordinary error"
    );
    assert!(
        chats
            .iter()
            .all(|fields| attr(fields, telemetry::attribute::PROVIDER_NAME) == Some(STANDBY)),
        "every chat span must name the endpoint that served it, through a failover chain \
         the configured adapter cannot know, and `unknown` on every span is worse than no \
         attribute because it looks like coverage"
    );

    println!(
        "\nProven: an incident triaged by a model against tools it does not own, with the \
         preferred region down for the entire run and the run never seeing it; paused before \
         the one step that changes anything and resumed in another process from {} bytes; \
         rolled back exactly once despite an immediate repeat; verified; written up; and the \
         same bytes with the approval withheld changed nothing at all.",
        saved.len()
    );
}
