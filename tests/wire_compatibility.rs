//! Wire-shape compatibility: the promise that data this crate wrote yesterday still loads
//! tomorrow.
//!
//! The Rust API surface is not the only thing consumers depend on. A
//! [`SessionCheckpoint`] is written to disk and resumed days later; a [`StepRecord`] is the
//! durable audit trail an autonomous run is judged by; [`Bounds`] is persisted as policy.
//! Rename a field, change a type, or drop a `#[serde(default)]` and none of that fails to
//! compile, it fails at 3am, on a consumer's stored data, with a deserialization error or,
//! worse, a silently defaulted value.
//!
//! `cargo public-api` catches changes to the *Rust* surface. Nothing catches this, so these
//! tests do:
//!
//! 1. **Key-set pinning.** Every durable type's serialized top-level keys are pinned exactly.
//!    Adding, removing or renaming a field fails here and must be a deliberate CHANGELOG
//!    entry, the field NAMES are the wire contract, not the Rust field names.
//! 2. **Backward-load proof.** A minimal historical payload, the shape an older version
//!    wrote, with every optional field absent, must still deserialize. This is the half that
//!    actually protects a consumer's stored checkpoints, and it only holds while the
//!    `#[serde(default)]` attributes stay put.
//!
//! Values are deliberately NOT pinned: they churn without breaking anyone. Shape is the
//! contract.

#![cfg(feature = "client")] // several durable types live in the client ring

use polarstrike_agentic::bounds::{Bounds, Pricing, PricingTable, StopReason};
use polarstrike_agentic::content::{Chunk, Fence, Provenance};
use polarstrike_agentic::graph::{
    END, FnNode, Graph, GraphBounds, GraphCheckpoint, GraphSession, GraphState, GraphStopReason,
    NodeError, NodeRecord, NodeRecordKind,
};
use polarstrike_agentic::memory::MemoryRecord;
use polarstrike_agentic::message::{Attachment, AttachmentSource, Message, Role};
use polarstrike_agentic::protocol::{JsonProtocol, TextAnswer, ToolCall};
use polarstrike_agentic::retriever::{Document, RetrievalFilter};
use polarstrike_agentic::session::{
    AgenticSession, ModelReply, SessionCheckpoint, SessionConfig, Turn,
};
use polarstrike_agentic::step::{Attribution, StepKind, StepRecord, Usage};
use serde_json::{Value, json};

/// Assert the serialized top-level key set exactly, with a message that prints the drift.
///
/// Sorted on both sides so field order is not part of the contract (serde emits declaration
/// order; reordering fields is not a wire break and must not fail here).
fn assert_keys(label: &str, value: &Value, expected: &[&str]) {
    let actual: Vec<String> = value
        .as_object()
        .unwrap_or_else(|| panic!("{label} must serialize to a JSON object, got: {value}"))
        .keys()
        .cloned()
        .collect();
    let mut actual_sorted = actual.clone();
    actual_sorted.sort();
    let mut expected_sorted: Vec<String> = expected.iter().map(|s| (*s).to_string()).collect();
    expected_sorted.sort();

    assert_eq!(
        actual_sorted, expected_sorted,
        "{label}: the serialized shape changed. Consumers persist this type, so a rename or a \
         new required field breaks their stored data. If the change is intended, update this \
         list AND add a CHANGELOG entry under a breaking heading."
    );
}

// ---------------------------------------------------------------------------------------
// The audit trail
// ---------------------------------------------------------------------------------------

#[test]
fn a_step_record_keeps_its_wire_shape() {
    // The full literal is deliberate, and it is why this reads differently from a builder
    // call. Its graph twin has always been written this way and caught a new field the day
    // one was added; this one used `StepRecord::new`, so a field could be added to the audit
    // schema and reach consumers' databases without anything here objecting. `scope` was
    // added that way. Same guard, same shape, both directions now.
    let record = StepRecord {
        seq: 1,
        kind: StepKind::Invoke,
        tool: None,
        title: "Tool: lookup".to_string(),
        input: None,
        evidence: None,
        note: None,
        source: String::new(),
        duration: None,
        attribution: None,
        prompt_version: None,
        run_id: None,
        realm: None,
        principal: None,
        recorded_at_ms: None,
        scope: None,
    };
    let value = serde_json::to_value(&record).expect("StepRecord serializes");
    assert_keys(
        "StepRecord",
        &value,
        &[
            "seq",
            "kind",
            "tool",
            "title",
            "input",
            "evidence",
            "note",
            "source",
            "duration",
            "attribution",
            "prompt_version",
        ],
    );

    // Same blind spot as its graph twin: the identity fields skip when absent, so the
    // unstamped record above cannot pin `run_id`/`realm`/`principal`/`recorded_at_ms`. They
    // are the keys a consumer joins and filters on, pin the shape a driver really writes.
    let stamped = record.stamped(
        Some("run-9"),
        Some("acme"),
        Some("user:dana"),
        Some(1_700_000_000_001),
    );
    // And the nested shape. `scope` skips when absent exactly like the identity fields, so
    // neither assertion here can pin it: a rename to `stepScope` would leave both green while
    // every delegated child row stopped loading. It is what separates a child loop's `seq` 1
    // from the parent's under one run id, so an unreadable one costs the ambiguity it removes.
    let nested: StepRecord = serde_json::from_value(json!({
        "seq": 1,
        "kind": "invoke",
        "title": "Tool: lookup",
        "source": "model",
        "run_id": "run-9",
        "scope": "specialist"
    }))
    .expect("a scoped StepRecord loads");
    assert_eq!(nested.scope.as_deref(), Some("specialist"));
    assert_eq!(
        serde_json::to_value(&nested).expect("a scoped StepRecord serializes")["scope"],
        json!("specialist")
    );

    let value = serde_json::to_value(&stamped).expect("a stamped StepRecord serializes");
    assert_keys(
        "StepRecord (stamped)",
        &value,
        &[
            "seq",
            "kind",
            "tool",
            "title",
            "input",
            "evidence",
            "note",
            "source",
            "duration",
            "attribution",
            "prompt_version",
            "run_id",
            "realm",
            "principal",
            "recorded_at_ms",
        ],
    );
    assert_eq!(value["run_id"], json!("run-9"));
    assert_eq!(value["realm"], json!("acme"));
    assert_eq!(value["principal"], json!("user:dana"));
    assert_eq!(value["recorded_at_ms"], json!(1_700_000_000_001u64));
}

#[test]
fn a_step_record_written_by_an_older_version_still_loads() {
    // The shape before `attribution` and `prompt_version` existed. Both carry
    // `#[serde(default)]`; drop either and every stored record stops loading.
    let historical = json!({
        "seq": 1,
        "kind": "invoke",
        "tool": "lookup",
        "title": "Tool: lookup",
        "input": null,
        "evidence": null,
        "note": null,
        "source": "model+tool",
        "duration": null
    });
    let record: StepRecord =
        serde_json::from_value(historical).expect("a pre-attribution StepRecord must still load");
    assert_eq!(record.seq, 1);
    assert!(record.attribution.is_none());
    assert!(record.prompt_version.is_none());
}

#[test]
fn the_step_kind_wire_tokens_are_pinned() {
    // These strings land in consumers' databases and in their queries.
    for (kind, token) in [
        (StepKind::Invoke, "invoke"),
        (StepKind::Finish, "finish"),
        (StepKind::Note, "note"),
    ] {
        assert_eq!(
            serde_json::to_value(kind).unwrap(),
            json!(token),
            "StepKind wire token changed - stored rows and consumer queries reference it"
        );
    }
}

#[test]
fn usage_and_attribution_keep_their_wire_shapes() {
    let usage = serde_json::to_value(Usage::default()).expect("Usage serializes");
    assert_keys(
        "Usage",
        &usage,
        &[
            "model_rounds",
            "tool_invocations",
            "prompt_tokens",
            "completion_tokens",
            "cached_tokens",
            "cost_micros",
            "tool_time_ms",
            "model_time_ms",
            "first_response_ms",
            // Added when provider prompt caching landed. Both `#[serde(default)]`, so a
            // checkpoint written before them still loads, proven just below.
            "cache_read_tokens",
            "cache_write_tokens",
        ],
    );

    let attribution = serde_json::to_value(Attribution::new("gpt-4o-mini", "openai"))
        .expect("Attribution serializes");
    assert_keys("Attribution", &attribution, &["model", "provider"]);
}

#[test]
fn a_usage_written_before_prompt_caching_still_loads() {
    // The half that protects real stored data: a checkpoint written by a version with no
    // notion of prompt caching must resume, reading the absent counters as zero rather
    // than failing the whole load.
    let historical = json!({
        "prompt_tokens": 1_200,
        "completion_tokens": 300,
        "model_rounds": 4,
        "tool_invocations": 2,
    });
    let usage: Usage = serde_json::from_value(historical).expect("a pre-cache Usage loads");
    assert_eq!(usage.prompt_tokens, 1_200);
    assert_eq!((usage.cache_read_tokens, usage.cache_write_tokens), (0, 0));
    assert_eq!(
        usage.total_tokens(),
        1_500,
        "with no cache traffic the gated total is unchanged from before"
    );
}

#[test]
fn a_pricing_written_before_cache_rates_round_trips_unchanged() {
    // Undeclared cache rates are SKIPPED, not written as null, so a stored pricing policy
    // survives a load/save cycle through this version byte-identically.
    let historical = json!({
        "prompt_micros_per_1k": 3_000,
        "completion_micros_per_1k": 15_000,
    });
    let pricing: Pricing =
        serde_json::from_value(historical.clone()).expect("a pre-cache Pricing loads");
    assert_eq!(pricing.cache_read_micros_per_1k, None);
    assert_eq!(
        serde_json::to_value(pricing).unwrap(),
        historical,
        "re-serializing must not introduce keys the consumer never wrote"
    );
    // And an undeclared rate bills at the full prompt rate, never a guessed discount.
    assert_eq!(pricing.effective_cache_read_micros_per_1k(), 3_000);
}

// ---------------------------------------------------------------------------------------
// The pause point
// ---------------------------------------------------------------------------------------

#[test]
fn a_session_checkpoint_keeps_its_wire_shape() {
    // Taken from a REAL session rather than hand-built: `state` is a private type, and the
    // shape that matters is the one the library actually writes.
    let session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        vec![Message::system("contract"), Message::user("grounding")],
    );
    let value = serde_json::to_value(session.checkpoint()).expect("SessionCheckpoint serializes");
    assert_keys(
        "SessionCheckpoint",
        &value,
        &[
            "messages",
            "state",
            "repairs",
            "seq",
            "stopped",
            "usage",
            "consumed",
            "pending_steps",
            "attributions",
        ],
    );
}

#[test]
fn a_message_keeps_its_wire_shape_and_role_tokens() {
    let value = serde_json::to_value(Message::user("hello")).expect("Message serializes");
    assert_keys("Message", &value, &["role", "content"]);

    for (role, token) in [
        (Role::System, "system"),
        (Role::User, "user"),
        (Role::Assistant, "assistant"),
    ] {
        assert_eq!(
            serde_json::to_value(role).unwrap(),
            json!(token),
            "Role wire token changed - it is inside every stored checkpoint"
        );
    }
}

// ---------------------------------------------------------------------------------------
// Persisted policy
// ---------------------------------------------------------------------------------------

#[test]
fn a_message_written_before_attachments_still_loads() {
    // Every stored transcript predates `attachments`, and it is the one field on `Message`
    // that can be absent. The historical checkpoint payload above already carries a two-key
    // message and so covers this by accident, which is exactly the problem: that test is
    // named for checkpoints, and adding `attachments` to its fixture would drop the coverage
    // with nothing to say so.
    let historical = json!({ "role": "user", "content": "look into host-7" });
    let message: Message = serde_json::from_value(historical)
        .expect("a Message written before attachments existed must still load");
    assert_eq!(message.content, "look into host-7");
    assert!(
        message.attachments.is_empty(),
        "an absent field must read as none, not as something a later default invented"
    );

    // And the round trip is byte-identical: `skip_serializing_if` is what keeps a text-only
    // message at exactly the two keys it always had, so a stored transcript rewritten by this
    // version does not grow a key every older reader would have to tolerate.
    let rewritten = serde_json::to_value(&message).expect("Message serializes");
    assert_eq!(
        rewritten,
        json!({ "role": "user", "content": "look into host-7" })
    );
}

#[test]
fn bounds_keeps_its_wire_shape() {
    let value = serde_json::to_value(Bounds::default()).expect("Bounds serializes");
    assert_keys(
        "Bounds",
        &value,
        &[
            "max_model_rounds",
            "max_tool_invocations",
            "max_repairs",
            "wall_clock",
            "max_steps",
            "tool_result_cap_bytes",
            "max_reply_bytes",
            "max_total_tokens",
            "max_cost_micros",
            "pricing",
        ],
    );
}

#[test]
fn a_bounds_written_before_the_spend_ceilings_still_loads() {
    // `STABILITY.md` §2 names this one outright, "a persisted `Bounds` still parses", and
    // it was the durable type with a pinned key set and no historical payload behind it.
    // `bounds_keeps_its_wire_shape` above serializes a CURRENT `Bounds`, so it says nothing
    // about reading an older one: strip every `#[serde(default = "…")]` off this struct and
    // that test still passes while every stored budget stops loading.
    //
    // The second half is the one §2 calls worse than a failure. `max_total_tokens` carries
    // `#[serde(default = "default_max_total_tokens")]`, not a bare `#[serde(default)]`.
    // Change it to the bare form and an old payload still loads, with a ceiling of **zero**,
    // which is not a parse error, is not a panic, and stops every run that reads it. So the
    // absent fields are asserted at their documented values rather than merely at "loaded".
    let historical = json!({
        "max_model_rounds": 8,
        "max_tool_invocations": 16,
        "max_repairs": 2,
        "wall_clock": { "secs": 300, "nanos": 0 },
        "max_steps": 64,
        "tool_result_cap_bytes": 2_000
    });
    let bounds: Bounds = serde_json::from_value(historical)
        .expect("a Bounds written before the spend ceilings existed must still load");

    // What the old payload said is what it still means.
    assert_eq!(bounds.max_model_rounds, 8);
    assert_eq!(bounds.max_tool_invocations, 16);
    assert_eq!(bounds.max_repairs, 2);
    assert_eq!(bounds.wall_clock, std::time::Duration::from_secs(300));
    assert_eq!(bounds.max_steps, 64);
    assert_eq!(bounds.tool_result_cap_bytes, 2_000);

    // What it did not say comes back at the documented default, NOT at zero.
    assert_eq!(
        bounds.max_total_tokens, 250_000,
        "a token ceiling of 0 would stop every run that loaded an old budget"
    );
    assert_eq!(
        bounds.max_cost_micros, 5_000_000,
        "a cost ceiling of 0 fires the moment pricing is declared"
    );
    assert_eq!(bounds.max_reply_bytes, 32 * 1024 * 1024);
    assert!(
        bounds.pricing.is_free(),
        "an undeclared rate must bill at a DECLARED zero, not at whatever a later default \
         happens to be"
    );
}

#[test]
fn a_pricing_table_still_loads_from_the_bare_pricing_shape_that_predates_it() {
    // `pricing` was a single `Pricing` before per-model rates existed. The compat shim is an
    // untagged enum in src/bounds.rs; without it, every persisted `Bounds` fails to load.
    let flat = json!({"prompt_micros_per_1k": 150, "completion_micros_per_1k": 600});
    let table: PricingTable =
        serde_json::from_value(flat).expect("a pre-table Pricing must still load as a table");
    assert_eq!(table.default.prompt_micros_per_1k, 150);
    assert!(
        table.by_model.is_empty(),
        "a flat rate must load as a table with only a default"
    );

    // And the table shape itself round-trips.
    let table_shape = json!({
        "default": {"prompt_micros_per_1k": 1, "completion_micros_per_1k": 2},
        "by_model": {"gpt-4o-mini": {"prompt_micros_per_1k": 3, "completion_micros_per_1k": 4}}
    });
    let parsed: PricingTable = serde_json::from_value(table_shape).expect("table shape loads");
    assert_eq!(parsed.by_model.len(), 1);
}

#[test]
fn pricing_keeps_its_wire_shape() {
    let value = serde_json::to_value(Pricing::FREE).expect("Pricing serializes");
    assert_keys(
        "Pricing",
        &value,
        &["prompt_micros_per_1k", "completion_micros_per_1k"],
    );
}

#[test]
fn graph_bounds_keeps_its_wire_shape() {
    // `Bounds` has been pinned since it shipped; its graph twin was not, and the twin is the
    // one that just grew a field. A budget type is worth pinning for a reason its records are
    // not: every ceiling carries `#[serde(default)]`, so a renamed key does not fail to load
    //, it loads as the DEFAULT. An operator's stored `max_cost_micros: 200_000` silently
    // becomes 20_000_000 and the run they thought was capped is not.
    let value = serde_json::to_value(GraphBounds::default()).expect("GraphBounds serializes");
    assert_keys(
        "GraphBounds",
        &value,
        &[
            "max_super_steps",
            "max_node_visits",
            "max_frontier",
            "wall_clock",
            "max_total_tokens",
            "max_cost_micros",
            "pricing",
        ],
    );
}

#[test]
fn a_stored_graph_budget_keeps_the_ceilings_it_was_given() {
    // The direction that matters: a config written before `pricing` existed must load with
    // the ceilings the operator set intact, and must not be quietly re-defaulted.
    let historical = json!({
        "max_super_steps": 4,
        "max_node_visits": 2,
        "max_frontier": 3,
        "wall_clock": {"secs": 30, "nanos": 0},
        "max_total_tokens": 1_000,
        "max_cost_micros": 200_000
    });
    let bounds: GraphBounds =
        serde_json::from_value(historical).expect("a pre-pricing GraphBounds must still load");
    assert_eq!(bounds.max_super_steps, 4);
    assert_eq!(
        bounds.max_cost_micros, 200_000,
        "a stored ceiling must survive; falling back to the default LOOSENS a budget"
    );
    assert!(
        bounds.pricing.is_none() && !bounds.cost_ceiling_is_enforceable(),
        "an old config prices nothing at the graph level, and reports that honestly"
    );
}

#[test]
fn the_stop_reason_wire_tokens_are_pinned() {
    // A stop reason is recorded and reported; consumers branch on these strings.
    for (reason, token) in [
        (StopReason::RoundsExhausted, "RoundsExhausted"),
        (StopReason::RepairsExhausted, "RepairsExhausted"),
        (StopReason::WallClockExceeded, "WallClockExceeded"),
        (StopReason::StepCapReached, "StepCapReached"),
        (StopReason::TokenBudgetExhausted, "TokenBudgetExhausted"),
        (StopReason::CostBudgetExhausted, "CostBudgetExhausted"),
        (StopReason::LedgerDenied, "LedgerDenied"),
        (StopReason::Cancelled, "Cancelled"),
    ] {
        assert_eq!(
            serde_json::to_value(reason).unwrap(),
            json!(token),
            "StopReason wire token changed"
        );
    }
}

// ---------------------------------------------------------------------------------------
// The graph half of the estate
//
// STABILITY.md §2 promises that "a `SessionCheckpoint` or `GraphCheckpoint` written today
// resumes tomorrow" and names THIS FILE as the mechanism. Until now the file did not mention
// `GraphCheckpoint` once: the promise was mechanised for one of the crate's two resumable
// state machines and merely asserted for the other. A paused human-in-the-loop workflow is
// exactly the durable data with the longest shelf life, it sits in a database until a person
// gets round to approving it, so this is the checkpoint most likely to be old when it loads.
// ---------------------------------------------------------------------------------------

/// The state a graph checkpoint is generic over. Deliberately trivial: the pin is on the
/// *envelope's* shape, and a consumer's own state type is their contract, not the crate's.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Blackboard {
    approved: bool,
}

impl GraphState for Blackboard {
    type Update = bool;
    fn apply(&mut self, update: bool) {
        self.approved = update;
    }
}

fn paused_graph_checkpoint() -> GraphCheckpoint<Blackboard> {
    let graph = Graph::builder()
        .node(FnNode::new("plan", |_s: Blackboard| async {
            Ok::<_, NodeError>(false)
        }))
        .node(FnNode::new("apply", |_s: Blackboard| async {
            Ok::<_, NodeError>(true)
        }))
        .entry("plan")
        .edge("plan", "apply")
        .edge("apply", END)
        .interrupt_before("apply")
        .build()
        .expect("a two-node graph with an interrupt is valid");
    // Checkpoint from a live session rather than by hand, so the pin sees the field set the
    // crate actually writes.
    let mut session = GraphSession::new(
        &graph,
        GraphBounds::default(),
        Blackboard { approved: false },
    );
    session.start();
    session.checkpoint()
}

#[test]
fn a_graph_checkpoint_keeps_its_wire_shape() {
    let value =
        serde_json::to_value(paused_graph_checkpoint()).expect("GraphCheckpoint serializes");
    assert_keys(
        "GraphCheckpoint",
        &value,
        &[
            "state",
            "frontier",
            "super_step",
            "visits",
            "phase",
            "interrupt_cleared",
            "stopped",
            "seq",
            "consumed",
            "pending_records",
            // Added when graphs gained aggregate spend ceilings. `#[serde(default)]`, so an
            // older checkpoint resumes as an unspent run, proven just below.
            "usage",
        ],
    );
}

#[test]
fn a_graph_checkpoint_written_by_an_older_version_still_loads() {
    // The half that actually protects stored data. Every field except `state` and `phase`
    // carries `#[serde(default)]`, so a payload that predates them still resumes. Drop one
    // of those attributes and this fails; add a new REQUIRED field and it fails too, which
    // is the whole point, the failure has to happen here rather than in a consumer's
    // production resume.
    let historical = json!({
        "state": { "approved": false },
        "phase": "Run"
    });
    let restored: GraphCheckpoint<Blackboard> =
        serde_json::from_value(historical).expect("a minimal historical checkpoint must load");
    assert!(!restored.state.approved);
    assert_eq!(restored.consumed, std::time::Duration::ZERO);
    assert!(restored.pending_records.is_empty());
}

#[test]
fn a_checkpoint_paused_mid_tool_by_an_older_version_still_resumes() {
    // The kernel stopped handing out one tool at a time and now hands over the whole batch,
    // which changed the state machine's variant. Checkpoints written by the previous version
    // are in consumers' databases RIGHT NOW, each one a paused investigation, and a renamed
    // variant would have turned every one of them into a payload that cannot be loaded.
    //
    // Both spellings deserialize. The old one folds into the new by putting its pending call
    // at the head of its queue, which is exactly what it meant.
    let historical = json!({
        "messages": [{"role": "user", "content": "look into host-7"}],
        "state": {
            "AwaitTool": {
                "tool": "rule_history",
                "input": {"rule_id": "r-1"},
                "queue": [{"tool": "asset_lookup", "input": {"host": "host-7"}}]
            }
        },
        "repairs": 0,
        "seq": 3,
        "stopped": null,
        "usage": {"prompt_tokens": 10, "completion_tokens": 4, "model_rounds": 1,
                  "tool_invocations": 0},
        "consumed": {"secs": 2, "nanos": 0},
        "pending_steps": []
    });
    let checkpoint: SessionCheckpoint =
        serde_json::from_value(historical).expect("a pre-batch checkpoint must still resume");

    let mut session = AgenticSession::resume(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        checkpoint,
    );
    let turn = session.start();
    let Turn::RunTools { calls } = turn else {
        panic!("a checkpoint paused mid-tool must resume to its pending calls, got {turn:?}")
    };
    assert_eq!(
        calls.len(),
        2,
        "the pending call AND its queue - dropping the queue would silently skip work the \
         model asked for"
    );
    assert_eq!(
        calls[0].tool, "rule_history",
        "the pending call comes first"
    );
    assert_eq!(calls[1].tool, "asset_lookup");
    assert_eq!(calls[0].input, json!({"rule_id": "r-1"}));

    // A checkpoint with no `queue` at all - the shape before batches existed - is a
    // one-call batch.
    let older = json!({
        "messages": [],
        "state": {"AwaitTool": {"tool": "rule_history", "input": {}}},
        "repairs": 0,
        "seq": 1,
        "stopped": null,
        "usage": {"prompt_tokens": 0, "completion_tokens": 0, "model_rounds": 0,
                  "tool_invocations": 0},
        "consumed": {"secs": 0, "nanos": 0},
        "pending_steps": []
    });
    let checkpoint: SessionCheckpoint =
        serde_json::from_value(older).expect("a pre-queue checkpoint must still resume");
    let mut session = AgenticSession::resume(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        checkpoint,
    );
    let Turn::RunTools { calls } = session.start() else {
        panic!("expected the pending call")
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool, "rule_history");
}

#[test]
fn a_single_call_pause_is_written_in_the_shape_the_previous_version_can_read() {
    // Forward compatibility, which matters for a different reason than backward: a rollback
    // in the middle of an incident must not also be a data migration. A single-call pause is
    // every one-tool turn and therefore the overwhelming majority, and it has an exact
    // representation in the old shape - so it is written that way.
    //
    // A genuinely multi-call batch is written in the new spelling, because there is no
    // honest way to express it in the old one.
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new()).with_tool_names(["a", "b"])),
        vec![Message::user("q")],
    );
    session.start();
    session
        .feed_model_reply(ModelReply::new(
            r#"{"action":"tool","tool":"a","input":{"k":1}}"#,
            0,
            0,
        ))
        .expect("the session was awaiting a reply");
    let value = serde_json::to_value(session.checkpoint()).expect("checkpoint serializes");
    assert_eq!(
        value["state"]["AwaitTool"]["tool"],
        json!("a"),
        "a one-call pause keeps the old spelling so an older build can still load it: {}",
        value["state"]
    );
    assert!(
        value["state"].get("AwaitTools").is_none(),
        "and does not ALSO write the new one: {}",
        value["state"]
    );

    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new()).with_tool_names(["a", "b"])),
        vec![Message::user("q")],
    );
    session.start();
    session
        .feed_model_reply(ModelReply::new(
            r#"{"action":"tools","calls":[{"tool":"a","input":{}},{"tool":"b","input":{}}]}"#,
            0,
            0,
        ))
        .expect("the session was awaiting a reply");
    let value = serde_json::to_value(session.checkpoint()).expect("checkpoint serializes");
    assert_eq!(
        value["state"]["AwaitTools"]["calls"]
            .as_array()
            .map(Vec::len),
        Some(2),
        "a real batch is written as a batch: {}",
        value["state"]
    );
}

#[test]
fn every_paused_state_this_version_writes_is_one_this_version_can_read() {
    // Backward compatibility is tested above; this is the property underneath it, and it was
    // missing for two of the four states.
    //
    // `State` serializes THROUGH `StateWire`, so the conversions run only when serde does.
    // The existing coverage went one way or neither: the multi-call batch is checked as it is
    // written and never read back, and `Over` is checkpointed and resumed by handing the
    // struct straight to `resume`, no serialization anywhere, so its two conversion arms had
    // never executed. A `StateWire` variant renamed on one side of that pair would have kept
    // every one of those tests green while a real checkpoint file failed to load: a finished
    // run that cannot be reopened, or a batch that comes back empty.
    //
    // So each state goes to a STRING and back, which is what a database column holds.
    let round_trip = |session: &AgenticSession<JsonProtocol<TextAnswer>>| {
        let text = serde_json::to_string(&session.checkpoint()).expect("checkpoint serializes");
        let restored: SessionCheckpoint =
            serde_json::from_str(&text).expect("and comes back the way a state file arrives");
        AgenticSession::resume(
            SessionConfig::new(JsonProtocol::new(TextAnswer::new()).with_tool_names(["a", "b"])),
            restored,
        )
    };
    let started = || {
        let mut session = AgenticSession::new(
            SessionConfig::new(JsonProtocol::new(TextAnswer::new()).with_tool_names(["a", "b"])),
            vec![Message::user("q")],
        );
        session.start();
        session
    };

    // ---- awaiting the model: the state a run spends most of its life in.
    assert!(
        matches!(round_trip(&started()).start(), Turn::CallModel),
        "a run paused before a model call must resume to that call"
    );

    // ---- a one-call batch, written in the OLD spelling and read back as a batch of one.
    let mut session = started();
    session
        .feed_model_reply(ModelReply::new(
            r#"{"action":"tool","tool":"a","input":{"k":1}}"#,
            0,
            0,
        ))
        .expect("the session was awaiting a reply");
    let Turn::RunTools { calls } = round_trip(&session).start() else {
        panic!("a one-call pause must resume to its call")
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool, "a");
    assert_eq!(calls[0].input, json!({"k": 1}));

    // ---- a real batch, written in the NEW spelling. This is the arm that had never run:
    // one that dropped or reordered the calls would leave the write-side test green and
    // silently skip work the model asked for.
    let mut session = started();
    session
        .feed_model_reply(ModelReply::new(
            r#"{"action":"tools","calls":[{"tool":"a","input":{"i":1}},{"tool":"b","input":{"i":2}}]}"#,
            0,
            0,
        ))
        .expect("the session was awaiting a reply");
    let Turn::RunTools { calls } = round_trip(&session).start() else {
        panic!("a batch pause must resume to its batch")
    };
    assert_eq!(
        calls.iter().map(|c| c.tool.as_str()).collect::<Vec<_>>(),
        vec!["a", "b"],
        "in call order: the results are fed back positionally, so an order change is a \
         silent mismatch between call and result"
    );
    assert_eq!(calls[1].input, json!({"i": 2}));

    // ---- and a finished run. A driver that checkpoints after every turn writes this one,
    // and it must reopen as finished rather than as work still to do.
    let mut session = started();
    session
        .feed_model_reply(ModelReply::new(
            r#"{"action":"conclude","answer":"done"}"#,
            0,
            0,
        ))
        .expect("the session was awaiting a reply");
    assert!(
        matches!(round_trip(&session).start(), Turn::Stopped { .. }),
        "a finished run must reopen finished, not hand the driver another turn"
    );
}

#[test]
fn the_types_a_consumer_persists_outside_a_checkpoint_keep_their_wire_shape() {
    // `StepRecord` and `NodeRecord` are pinned here because consumers store them. So are
    // these, and they were not: a `MemoryStore` over a database holds `MemoryRecord` rows,
    // and a retriever over a vector index holds `Document`s. The argument is identical - a
    // rename lands in someone else's data, not in a compile error - and the three types most
    // obviously in that position were the ones nothing checked.
    //
    // `Chunk` is here for a narrower reason: it is what `chunk_text` returns and what a
    // consumer feeds an embedder, so its offsets are an interface even when nothing stores
    // them.
    let record = MemoryRecord {
        text: "the host was isolated on 2026-08-19".to_string(),
        tags: vec!["acme".to_string(), "incident".to_string()],
        metadata: json!({ "ticket": "INC-42" }),
    };
    assert_keys(
        "MemoryRecord",
        &serde_json::to_value(&record).expect("MemoryRecord serializes"),
        &["text", "tags", "metadata"],
    );
    // ...and round-trips, because a store reads its own rows back.
    let restored: MemoryRecord =
        serde_json::from_value(serde_json::to_value(&record).expect("serializes"))
            .expect("a stored row must load again");
    assert_eq!(restored.text, record.text);
    assert_eq!(restored.tags, record.tags);

    let document = Document {
        id: "doc-1".to_string(),
        text: "runbook".to_string(),
        score: 0.75,
        metadata: json!({ "source": "wiki" }),
    };
    assert_keys(
        "Document",
        &serde_json::to_value(&document).expect("Document serializes"),
        &["id", "text", "score", "metadata"],
    );

    let chunk = Chunk {
        text: "a slice".to_string(),
        start: 0,
        end: 7,
    };
    assert_keys(
        "Chunk",
        &serde_json::to_value(&chunk).expect("Chunk serializes"),
        &["text", "start", "end"],
    );
}

#[test]
fn a_node_record_keeps_its_wire_shape() {
    // The workflow audit trail: what a consumer persists to answer "what did this run do",
    // and the graph analogue of `StepRecord`.
    //
    // The full literal is deliberate. A field added to the audit schema must fail to compile
    // HERE, where the fix is to think about stored rows, rather than silently in a consumer's
    // database. It has already done that job once: the identity fields below.
    let record = NodeRecord {
        seq: 1,
        super_step: 0,
        node: "plan".to_string(),
        kind: NodeRecordKind::Ran,
        note: Some("node `plan` ran".to_string()),
        duration: None,
        run_id: None,
        realm: None,
        principal: None,
        recorded_at_ms: None,
        scope: None,
    };
    let value = serde_json::to_value(&record).expect("NodeRecord serializes");
    assert_keys(
        "NodeRecord (unattributed)",
        &value,
        &["seq", "super_step", "node", "kind", "note", "duration"],
    );

    // And the shape a driver actually writes. The identity fields are
    // `skip_serializing_if = "Option::is_none"`, so an unstamped record, the one above,
    // does not carry them and CANNOT pin their names: a rename to `runId` would leave the
    // assertion above completely green. Serialize a stamped record or the four keys that
    // make the trail joinable are unguarded.
    let stamped = record.stamped(
        Some("run-9"),
        Some("acme"),
        Some("user:dana"),
        Some(1_700_000_000_001),
    );
    let value = serde_json::to_value(&stamped).expect("a stamped NodeRecord serializes");
    assert_keys(
        "NodeRecord (stamped)",
        &value,
        &[
            "seq",
            "super_step",
            "node",
            "kind",
            "note",
            "duration",
            "run_id",
            "realm",
            "principal",
            "recorded_at_ms",
        ],
    );
    assert_eq!(value["run_id"], json!("run-9"));
    assert_eq!(value["recorded_at_ms"], json!(1_700_000_000_001u64));

    // And a record from a nested graph. `scope` is skipped when absent for the same reason
    // the identity fields are, so it carries the same trap: neither assertion above can pin
    // its name, and a rename to `graphScope` would leave both of them green while every
    // stored nested row stopped loading. It is the field that makes `(run_id, scope, seq)`
    // a key, so an unreadable one costs exactly the ambiguity it was added to remove.
    let nested: NodeRecord = serde_json::from_value(json!({
        "seq": 1,
        "super_step": 0,
        "node": "score",
        "kind": "ran",
        "run_id": "run-9",
        "scope": "triage/deep"
    }))
    .expect("a scoped NodeRecord loads");
    assert_eq!(nested.scope.as_deref(), Some("triage/deep"));
    let value = serde_json::to_value(&nested).expect("a scoped NodeRecord serializes");
    assert_eq!(value["scope"], json!("triage/deep"));
}

#[test]
fn a_node_record_written_by_an_older_version_still_loads() {
    // Every field but `seq`/`super_step`/`node`/`kind` carries `#[serde(default)]`. Drop one
    // and every stored graph record from before that field stops loading.
    let historical = json!({"seq": 1, "super_step": 0, "node": "plan", "kind": "ran"});
    let restored: NodeRecord =
        serde_json::from_value(historical).expect("a pre-note NodeRecord must still load");
    assert_eq!(restored.seq, 1);
    assert!(restored.note.is_none());
    assert!(restored.duration.is_none());
    assert!(
        restored.run_id.is_none() && restored.recorded_at_ms.is_none(),
        "a record written before identity existed loads as unattributed, not as a failure"
    );
}

#[test]
fn the_node_record_kind_wire_tokens_are_pinned() {
    // These land in a consumer's database and in their queries, exactly like `StepKind`.
    for (kind, token) in [
        (NodeRecordKind::Ran, "ran"),
        (NodeRecordKind::Interrupted, "interrupted"),
        (NodeRecordKind::Failed, "failed"),
        (NodeRecordKind::Note, "note"),
    ] {
        assert_eq!(
            serde_json::to_value(kind).unwrap(),
            json!(token),
            "NodeRecordKind wire token changed - it is inside every stored node record"
        );
        // Exhaustive by construction: `NodeRecordKind` is deliberately not
        // `#[non_exhaustive]`, so a new kind fails to compile HERE until its token is
        // pinned. The graph stop reasons above cannot be guarded this way and are forced
        // in-crate instead.
        match kind {
            NodeRecordKind::Ran
            | NodeRecordKind::Interrupted
            | NodeRecordKind::Failed
            | NodeRecordKind::Note => {}
        }
    }
}

#[test]
fn the_graph_stop_reason_wire_tokens_are_pinned() {
    // This listed FOUR of seven: both budget reasons and `Cancelled` were absent, so a
    // rename of any of them was invisible here. It is the same miss the session half made
    // when `LedgerDenied` landed, in the same shape - a table naming some of a set passes
    // every assertion it makes.
    //
    // `GraphStopReason` is `#[non_exhaustive]`, so this crate cannot match it exhaustively
    // and cannot be forced to stay complete. The forcing lives in-crate, in
    // `graph::session::tests::every_stop_reason_renders_a_distinct_operator_readable_message`,
    // whose table now carries the token too. This remains the second pair of eyes.
    for (reason, token) in [
        (GraphStopReason::SuperStepsExhausted, "SuperStepsExhausted"),
        (GraphStopReason::NodeVisitCapReached, "NodeVisitCapReached"),
        (GraphStopReason::FrontierTooWide, "FrontierTooWide"),
        (GraphStopReason::WallClockExceeded, "WallClockExceeded"),
        (
            GraphStopReason::TokenBudgetExhausted,
            "TokenBudgetExhausted",
        ),
        (GraphStopReason::CostBudgetExhausted, "CostBudgetExhausted"),
        (GraphStopReason::Cancelled, "Cancelled"),
    ] {
        assert_eq!(
            serde_json::to_value(reason).unwrap(),
            json!(token),
            "GraphStopReason wire token changed"
        );
    }
}

#[test]
fn the_trust_tier_and_attachment_wire_tokens_are_pinned() {
    // Neither enum had a token test at all. `AttachmentSource` sits inside `Message`, which
    // sits inside every `SessionCheckpoint`, so its tokens are covered by STABILITY.md's
    // promise that a checkpoint written today resumes tomorrow. `Provenance` is the trust
    // tier itself - the type whose whole purpose is that untrusted content cannot be
    // mistaken for trusted - and a silently renamed tier is the one rename you would least
    // want to discover from a consumer's database.
    //
    // Both are deliberately exhaustive (their own docs say why), so unlike the stop reasons
    // these CAN be forced to stay complete from out here.
    for (tier, token) in [
        (Provenance::Contract, "Contract"),
        (Provenance::Operator, "Operator"),
        (Provenance::Evidence, "Evidence"),
    ] {
        assert_eq!(
            serde_json::to_value(tier).unwrap(),
            json!(token),
            "Provenance wire token changed"
        );
        match tier {
            Provenance::Contract | Provenance::Operator | Provenance::Evidence => {}
        }
    }

    for (source, expected) in [
        (
            AttachmentSource::Url("https://example.test/a.png".into()),
            json!({ "url": "https://example.test/a.png" }),
        ),
        (
            AttachmentSource::Base64("AAAA".into()),
            json!({ "base64": "AAAA" }),
        ),
    ] {
        assert_eq!(
            serde_json::to_value(&source).unwrap(),
            expected,
            "AttachmentSource wire shape changed"
        );
        match source {
            AttachmentSource::Url(_) | AttachmentSource::Base64(_) => {}
        }
    }
}

/// The three serializable public types nothing here named.
///
/// A sweep of every `#[derive(Serialize)]` public type against this file found `ToolCall`,
/// `Fence` and `RetrievalFilter` unnamed. Two are the shapes a consumer stores themselves;
/// the third is more serious than that.
///
/// **`ToolCall` rides inside every checkpoint parked mid-batch**, `State::AwaitTools` holds
/// a `Vec<ToolCall>`, and that is exactly the state a human-in-the-loop suspension sits in
/// while somebody decides. Its field names are on disk in approval queues.
///
/// It was *incidentally* pinned: the historical-checkpoint test above feeds
/// `{"tool":..,"input":..}` into a `Vec<ToolCall>`, so a rename would fail that
/// deserialization. Incidental is not the same as stated. That test exists to prove an old
/// spelling still loads, and rewriting its fixture, a reasonable thing to do to a
/// compatibility fixture, would take this pin with it, silently.
#[test]
fn the_serialized_shapes_nothing_else_names_are_pinned() {
    // ---- ToolCall: the element inside a parked batch.
    let call = ToolCall {
        tool: "issue_refund".to_string(),
        input: json!({"amount": 500}),
    };
    let value = serde_json::to_value(&call).expect("ToolCall serializes");
    assert_keys("ToolCall", &value, &["tool", "input"]);
    assert_eq!(value["tool"], json!("issue_refund"));

    // And it round-trips as the element of the batch state a suspension actually writes,
    // which is the claim that matters, a struct pinned in isolation says nothing about the
    // shape it is embedded in.
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new()).with_tool_names(["a", "b"])),
        vec![Message::user("q")],
    );
    session.start();
    session
        .feed_model_reply(ModelReply::new(
            r#"{"action":"tools","calls":[{"tool":"a","input":{"k":1}},{"tool":"b","input":{}}]}"#,
            0,
            0,
        ))
        .expect("the session was awaiting a reply");
    let parked = serde_json::to_value(session.checkpoint()).expect("checkpoint serializes");
    assert_eq!(
        parked["state"]["AwaitTools"]["calls"][0]["tool"],
        json!("a"),
        "the CALL's own key inside the parked batch, not just the array length: {}",
        parked["state"]
    );
    assert_eq!(
        parked["state"]["AwaitTools"]["calls"][0]["input"],
        json!({"k": 1}),
        "{}",
        parked["state"]
    );

    // ---- Fence: the untrusted-data markers. Serializable because a consumer stores their
    // configuration, and a stored fence that loads under different key names comes back as
    // the DEFAULT fence, which is a security setting reverting quietly.
    let fence = Fence {
        open: "<<OPEN>>".to_string(),
        close: "<<CLOSE>>".to_string(),
    };
    let value = serde_json::to_value(&fence).expect("Fence serializes");
    assert_keys("Fence", &value, &["open", "close"]);
    let back: Fence = serde_json::from_value(value).expect("Fence loads");
    assert_eq!(back.open, "<<OPEN>>");
    assert_eq!(back.close, "<<CLOSE>>");

    // ---- Attachment: rides inside `Message`, which is every checkpoint's transcript. It
    // looked pinned for as long as this sweep used a substring match, because
    // `AttachmentSource` contains the word `Attachment`, the same prefix collision twice in
    // one day. Its OWN two keys had never been asserted.
    //
    // `source` matters more than `media_type`: the two variants are "bytes I already have"
    // and "a URL the provider fetches from its own network", and a stored attachment that
    // loads as the wrong one changes who makes a request.
    let inline = Attachment::base64("image/png", "AAAA");
    let value = serde_json::to_value(&inline).expect("Attachment serializes");
    assert_keys("Attachment", &value, &["media_type", "source"]);
    assert_eq!(value["source"], json!({"base64": "AAAA"}));
    let fetched = Attachment::url("image/png", "https://example.test/a.png");
    assert_eq!(
        serde_json::to_value(&fetched).expect("Attachment serializes")["source"],
        json!({"url": "https://example.test/a.png"}),
        "the two sources must stay distinguishable on the wire: one sends bytes, the other          asks the provider's network to fetch them"
    );
    let back: Attachment =
        serde_json::from_value(serde_json::to_value(&fetched).expect("serializes"))
            .expect("Attachment loads");
    assert_eq!(back, fetched);

    // ---- RetrievalFilter: travels to a retriever backend, so its keys are that query's
    // wire format.
    let value =
        serde_json::to_value(RetrievalFilter::default()).expect("RetrievalFilter serializes");
    assert!(
        value.is_object(),
        "RetrievalFilter must serialize as an object: {value}"
    );
    let round: RetrievalFilter =
        serde_json::from_value(value.clone()).expect("RetrievalFilter loads");
    assert_eq!(
        serde_json::to_value(round).expect("and re-serializes"),
        value,
        "a filter must survive a round trip unchanged, or a stored query means something \
         different when it is read back"
    );
}
