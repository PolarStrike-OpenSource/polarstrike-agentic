//! A long investigation that must survive a process restart: checkpoint the session to a
//! string, lose the process, and resume from those bytes with everything already spent still
//! charged against the run.
//!
//! Run it: `cargo run --features "client" --example pause_and_resume`
//!
//! **Full explanation: `examples/pause_and_resume/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::ProviderError;
use serde::Deserialize;
use serde_json::{Value, json};

/// The model this run is priced and attributed against.
const MODEL: &str = "triage-mini";

/// What a valid conclusion IS for the triage desk.
struct TriageSpec;

/// The typed conclusion the spec validates into. Nothing else can leave the loop.
#[derive(Debug)]
struct Verdict {
    call: String,
    why: String,
}

impl FinishSpec for TriageSpec {
    type Output = Verdict;

    fn contract(&self) -> String {
        "\"call\":\"escalate|contain|close\",\"why\":\"<one line, citing the evidence>\""
            .to_string()
    }

    fn validate(&self, value: &Value) -> Result<Verdict, String> {
        // Every rejection reason names the missing contract term and never echoes a
        // model-supplied value, it lands in a trusted, unfenced repair instruction.
        let call = value
            .get("call")
            .and_then(Value::as_str)
            .ok_or("the finish object must carry a string `call` field")?;
        if !matches!(call, "escalate" | "contain" | "close") {
            return Err("`call` must be exactly one of: escalate, contain, close".to_string());
        }
        let why = value
            .get("why")
            .and_then(Value::as_str)
            .filter(|why| !why.trim().is_empty())
            .ok_or("the finish object must carry a non-empty string `why` field")?;
        Ok(Verdict {
            call: call.to_string(),
            why: why.to_string(),
        })
    }
}

/// The typed tool input: it deserializes into a real struct before the handler runs.
#[derive(Deserialize)]
struct TimelineQuery {
    host: String,
}

/// A "model": a queue of canned replies with the token counts a real endpoint would have
/// reported, so this runs with zero network. Each process below gets its OWN script,
/// the restarted process replays nothing, because the transcript came from the checkpoint.
struct Scripted(Mutex<Vec<(&'static str, u64, u64)>>);

impl Scripted {
    fn new(replies: Vec<(&'static str, u64, u64)>) -> Self {
        Self(Mutex::new(replies))
    }

    /// Replies the script still holds. Used as evidence that a run never called the model.
    fn unread(&self) -> usize {
        self.0
            .lock()
            .expect("the script mutex is never poisoned")
            .len()
    }
}

#[polarstrike_agentic::tool::tool_async_trait]
impl Provider for Scripted {
    fn id(&self) -> &str {
        "scripted"
    }

    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut replies = self.0.lock().expect("the script mutex is never poisoned");
        if replies.is_empty() {
            return Err(ProviderError::Transport("script exhausted".into()));
        }
        let (content, prompt, completion) = replies.remove(0);
        Ok(ChatReply::new(content)
            .with_usage(prompt, completion)
            .served_by("scripted", MODEL))
    }
}

/// The tool belt. Read-only, typed, and shared by both processes, tools are code, so the
/// restarted process rebuilds them rather than reading them out of the checkpoint.
fn tool_belt() -> ToolRegistry {
    let timeline = TypedTool::new(
        "host_timeline",
        "host_timeline {\"host\": \"<name>\"} → what happened on that host around the alert",
        json!({
            "type": "object",
            "properties": { "host": { "type": "string" } },
            "required": ["host"]
        }),
        // The handler receives the caller's authority alongside the typed input, read
        // tenancy from there, never from `input`, which the model wrote.
        |query: TimelineQuery, _invocation| async move {
            // A real timeline query costs real time, and that time is charged to the
            // session's wall clock, which is exactly what has to ride in the checkpoint.
            tokio::time::sleep(Duration::from_millis(300)).await;
            let events = match query.host.as_str() {
                "web-02" => json!([
                    { "t": "14:02:11", "what": "link opened in mail from vendor-billing.co" },
                    { "t": "14:02:51", "what": "powershell.exe -enc <b64> from outlook.exe" },
                    { "t": "14:04:07", "what": "SMB session opened to db-01 as svc-backup" },
                ]),
                "db-01" => json!([
                    { "t": "14:04:07", "what": "inbound SMB from web-02 as svc-backup" },
                    { "t": "14:04:09", "what": "listed the backups share; no process execution" },
                ]),
                _ => json!([]),
            };
            Ok(json!({ "host": query.host, "events": events }))
        },
    );
    ToolRegistry::new().register(timeline)
}

/// The session configuration: protocol, budgets, pricing. Rebuilt from scratch by every
/// process that touches this investigation, because it is code, not checkpoint data.
fn config(registry: &ToolRegistry, bounds: Bounds) -> SessionConfig<JsonProtocol<TriageSpec>> {
    // `for_registry` keeps the parser's bare-verb allow-list and the registry's dispatch
    // set on one source of truth.
    SessionConfig::new(JsonProtocol::for_registry(TriageSpec, registry))
        .with_bounds(bounds)
        .with_prompt_version("triage-v3")
}

/// The budget this investigation runs under. Cost enforcement needs declared pricing,
/// with the default free table the cost ceiling can never fire.
fn investigation_bounds() -> Bounds {
    Bounds::default()
        .with_wall_clock(Duration::from_secs(5))
        .with_max_model_rounds(6)
        .with_pricing(Pricing::per_million(3_000_000, 15_000_000))
        .with_max_cost_micros(150_000) // 15 cents, hard.
}

fn money(micros: u64) -> String {
    format!("${:.4}", micros as f64 / 1_000_000.0)
}

fn render(label: &str, usage: Usage) {
    println!(
        "  {label:<24} rounds {:<2} tool calls {:<2} tokens {:<6} spend {:<9} tool time {} ms",
        usage.model_rounds,
        usage.tool_invocations,
        usage.total_tokens(),
        money(usage.cost_micros),
        usage.tool_time_ms,
    );
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let registry = tool_belt();
    let caller = Caller::new("inv-4471")
        .with_realm("acme")
        .with_principal("user:dana");

    // ---------------------------------------------------------------- process #1 -----
    // The triage worker starts the investigation, gets one round of evidence in, and is
    // then evicted. A real driver checkpoints after every fed turn; this one checkpoints
    // once, at the moment the pod goes away.
    println!("--- process #1: the investigation starts ---");
    let (saved, at_pause) = {
        let protocol = JsonProtocol::for_registry(TriageSpec, &registry);
        let system = format!(
            "You are a SOC triage analyst. Reply with EXACTLY ONE JSON object.\n{}",
            protocol.instructions(&registry.catalog())
        );
        let mut session = AgenticSession::new(
            config(&registry, investigation_bounds()),
            vec![
                Message::system(system),
                Message::user(
                    "Alert 8812: EDR flagged encoded PowerShell on web-02 at 14:02. \
                     Decide: escalate, contain, or close.",
                ),
            ],
        );

        let provider = Scripted::new(vec![(
            r#"{"action":"tool","tool":"host_timeline","input":{"host":"web-02"}}"#,
            4_200,
            180,
        )]);
        let params = ChatParams::new(MODEL);

        // Two transitions, one model round, one tool dispatch, driven by hand against
        // the sans-IO session, which is what a driver that checkpoints between turns
        // looks like. Then the process is gone.
        let turn = match session.start() {
            Turn::CallModel => {
                let reply = provider
                    .chat(&params, session.messages())
                    .await
                    .expect("the scripted provider always has a reply for round 1");
                session
                    .feed_model_reply(ModelReply::from(&reply))
                    .expect("the session was awaiting a model reply")
            }
            other => panic!("a fresh session must open with a model call, got {other:?}"),
        };
        let turn = match turn {
            Turn::RunTools { calls } => {
                // This script asks for one tool at a time, so the batch has one call. A
                // driver expecting several would run them concurrently and feed the results
                // in call order via `feed_tool_results`.
                let call = &calls[0];
                let started = Instant::now();
                // A refused or failed tool is evidence, not a run failure.
                let evidence = registry
                    .dispatch(&call.tool, &call.input, &caller)
                    .await
                    .unwrap_or_else(|denial| json!({ "error": denial.to_string() }));
                let elapsed = started.elapsed();
                println!("  ran tool `{}` in {} ms", call.tool, elapsed.as_millis());
                session
                    .feed_tool_result(evidence, Some(elapsed))
                    .expect("the session was awaiting a tool result")
            }
            other => panic!("round 1 of the script asks for a tool, got {other:?}"),
        };

        let pending = match &turn {
            Turn::CallModel => "another model call",
            Turn::RunTools { calls } => calls[0].tool.as_str(),
            Turn::Finished { .. } => "nothing, it already finished",
            Turn::Stopped { .. } => "nothing, it already stopped",
        };
        println!("  <<< the pod is evicted; the session was pending: {pending}");

        // The pause point. `pending_steps` are the audit records the worker emitted but
        // never persisted, they ride along rather than being lost with the process.
        let checkpoint = session.checkpoint();
        let usage = session.usage();
        println!(
            "  checkpointed {} message(s), {} unpersisted step(s), {} ms of wall clock",
            checkpoint.messages.len(),
            checkpoint.pending_steps.len(),
            checkpoint.consumed.as_millis(),
        );
        (
            serde_json::to_string(&checkpoint).expect("a checkpoint is plain serde data"),
            usage,
        )
        // `session`, and the whole process it stood for, dies here. Only `saved` lives.
    };

    println!("  saved: {} bytes of JSON (stand-in for disk)", saved.len());
    render("at the pause:", at_pause);

    // ---------------------------------------------------------------- process #2 -----
    // A different worker picks the investigation back up. It has the bytes and the code;
    // it has none of the first process's memory.
    println!("\n--- process #2: resumed from those bytes ---");
    let restored: SessionCheckpoint =
        serde_json::from_str(&saved).expect("the checkpoint round-trips");
    let consumed = restored.consumed;
    let mut session = AgenticSession::resume(config(&registry, investigation_bounds()), restored);
    println!(
        "  wall clock: {} ms was already spent before the pause, so {} ms of the {} ms \
         budget remains, the pause did not refill it",
        consumed.as_millis(),
        session.remaining_wall_clock().as_millis(),
        investigation_bounds().wall_clock.as_millis(),
    );

    let provider = Scripted::new(vec![
        (
            r#"{"action":"tool","tool":"host_timeline","input":{"host":"db-01"}}"#,
            5_600,
            210,
        ),
        (
            r#"{"action":"conclude","call":"contain","why":"web-02 ran encoded PowerShell 40s after the mail link, then reached db-01 as svc-backup; db-01 shows access, no execution."}"#,
            6_900,
            260,
        ),
    ]);
    let recorder = InMemoryRecorder::new();
    let runner = Runner::new(
        &provider,
        &registry,
        ChatParams::new(MODEL),
        RunContext::new(&caller, &recorder),
    );

    let outcome = runner.run(&mut session).await;
    match &outcome {
        RunOutcome::Finished { output, .. } => {
            println!("  verdict : {}", output.call);
            println!("  why     : {}", output.why);
        }
        RunOutcome::Stopped { reason, .. } => println!("  stopped honestly: {reason}"),
        RunOutcome::Failed { error, .. } => println!("  failed: {error}"),
    }
    render("at the pause:", at_pause);
    render("after the resume:", outcome.usage());
    let persisted = recorder.steps();
    println!(
        "  audit trail: {} step(s) persisted by process #2, seq {:?}, seq 1 was emitted \
         BEFORE the pause and rode in the checkpoint",
        persisted.len(),
        persisted.iter().map(|step| step.seq).collect::<Vec<_>>(),
    );

    // ---------------------------------------------------------------- process #3 -----
    // The negative control. Same checkpoint, resumed under a token ceiling the pre-pause
    // spend has already reached. If pausing laundered the budget, this would run happily.
    println!("\n--- process #3: the same checkpoint, under a ceiling it has already hit ---");
    let restored: SessionCheckpoint =
        serde_json::from_str(&saved).expect("the checkpoint round-trips");
    let already_spent = at_pause.total_tokens();
    let mut session = AgenticSession::resume(
        config(
            &registry,
            investigation_bounds().with_max_total_tokens(already_spent),
        ),
        restored,
    );
    let provider = Scripted::new(vec![(
        r#"{"action":"conclude","call":"close","why":"nothing to see here"}"#,
        6_900,
        260,
    )]);
    let recorder = InMemoryRecorder::new();
    let runner = Runner::new(
        &provider,
        &registry,
        ChatParams::new(MODEL),
        RunContext::new(&caller, &recorder),
    );
    let outcome = runner.run(&mut session).await;
    match &outcome {
        // This is the whole point of the third act, so it must FAIL the example rather than
        // print a warning into a log nobody reads. An example that narrates its own negative
        // control and then exits 0 either way has not run a control.
        RunOutcome::Finished { output, .. } => {
            panic!(
                "BUDGET LAUNDERED, the resumed run concluded `{}` under a ceiling its \
                 pre-pause spend had already reached",
                output.call
            );
        }
        RunOutcome::Stopped { reason, .. } => {
            println!("  stopped honestly: {reason} (ceiling was {already_spent} tokens)");
        }
        RunOutcome::Failed { error, .. } => println!("  failed: {error}"),
    }
    println!(
        "  rounds are still {} and the script still holds {} unread reply, the restarted \
         process never called the model",
        outcome.usage().model_rounds,
        provider.unread(),
    );

    // Asserted, not narrated. Each of these is a claim the paragraph below makes.
    // NOT zero: a resumed run's usage INCLUDES what was spent before the pause. That is the
    // property this whole example exists to show. The claim is that the third process added
    // nothing to it.
    assert_eq!(
        outcome.usage().model_rounds,
        at_pause.model_rounds,
        "the restarted process must not add a round when the ceiling is already met"
    );
    assert_eq!(
        provider.unread(),
        1,
        "its scripted reply must go unread, proof the stop happened before the call, not after"
    );
    assert!(
        at_pause.total_tokens() > 0 && at_pause.tool_time_ms > 0,
        "the pause must carry real spend and real tool time, or the third act proves nothing"
    );

    println!(
        "\nProven: a session survives a process restart as {} bytes of JSON, and the spend, \
         the tool count, the audit records and the wall clock ride along with it, so a \
         resumed run continues its budget instead of getting a fresh one.",
        saved.len(),
    );
}
