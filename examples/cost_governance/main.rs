//! A support desk that must never quietly overspend on a ticket: a hard per-ticket money
//! ceiling that still holds when a fallback moves the run onto a model a hundred times the
//! price of the one the configuration named.
//!
//! Run it: `cargo run --features "client" --example cost_governance`
//!
//! **Full explanation: `examples/cost_governance/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Mutex;

use polarstrike_agentic::bounds::PricingTable;
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

/// The model the desk is configured to call. What actually serves a round is a different
/// fact, and this example exists because those two drift apart silently.
const CONFIGURED_MODEL: &str = "desk-mini";

/// The model the gateway fails over to when the configured deployment is busy. Priced.
const FALLBACK_MODEL: &str = "desk-pro";

/// The deployment the gateway then remaps the run onto, an id that is in no price list.
const REMAPPED_MODEL: &str = "desk-pro-2026-preview";

/// The transport: one gateway in front of several model deployments.
const GATEWAY: &str = "desk-gateway";

/// The hard ceiling for one ticket: 500,000 micro-currency, i.e. $0.50.
const CEILING_MICROS: u64 = 500_000;

/// The cumulative token ceiling. Deliberately generous, to show it is not the same bound.
const TOKEN_CEILING: u64 = 120_000;

/// What each model this desk may be served by costs.
///
/// The default is the rate an *unrecognised* model bills at, and it is set to the most
/// expensive tier the desk could plausibly be routed to. That is the fail-closed choice: an
/// unpriced model must bill at a real rate, because billing it at zero would disable the
/// cost ceiling precisely when a fallback or a gateway remap sprang a surprise model on the
/// run.
fn desk_pricing() -> PricingTable {
    PricingTable::flat(Pricing::per_million(30_000_000, 150_000_000))
        .with_model(CONFIGURED_MODEL, Pricing::per_million(150_000, 600_000))
        .with_model(FALLBACK_MODEL, Pricing::per_million(15_000_000, 75_000_000))
}

/// One scripted round: the reply the endpoint returns, the model it *reports* having served
/// it with, and the token counts it reports.
#[derive(Clone, Copy)]
struct Round {
    /// The raw assistant content, one JSON action object.
    reply: &'static str,
    /// The model id the endpoint says served this round.
    served_model: &'static str,
    /// Prompt tokens the endpoint reported.
    prompt_tokens: u64,
    /// Completion tokens the endpoint reported.
    completion_tokens: u64,
}

/// The run as the gateway actually served it: a cheap first round, then a failover onto the
/// expensive model, then a remap onto an id nobody put in the pricing table. Every one of
/// those three moves happens without the session asking for it.
fn served_rounds() -> [Round; 3] {
    [
        Round {
            reply: r#"{"action":"tool","tool":"ticket_history","input":{"ticket":"T-4471"}}"#,
            served_model: CONFIGURED_MODEL,
            prompt_tokens: 4_000,
            completion_tokens: 300,
        },
        Round {
            reply: r#"{"action":"tool","tool":"refund_policy","input":{"sku":"PS-KEYBOARD-2"}}"#,
            // The configured deployment rate-limited; the gateway failed over to the big model.
            served_model: FALLBACK_MODEL,
            prompt_tokens: 9_000,
            completion_tokens: 700,
        },
        Round {
            reply: r#"{"action":"tool","tool":"ticket_history","input":{"ticket":"T-4402"}}"#,
            // And then remapped to a preview deployment that is in nobody's price list.
            served_model: REMAPPED_MODEL,
            prompt_tokens: 10_000,
            completion_tokens: 300,
        },
    ]
}

/// A "model": scripted replies with per-round attribution, so the example runs with no
/// network and no key. Each reply names the model that ACTUALLY served it, which is how a
/// failover or a gateway remap reaches the session in production, through
/// [`ChatReply::served_by`] and nowhere else.
struct ScriptedDesk(Mutex<Vec<Round>>);

#[provider_async_trait]
impl Provider for ScriptedDesk {
    fn id(&self) -> &str {
        GATEWAY
    }

    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut rounds = self
            .0
            .lock()
            .expect("the scripted desk lock is only taken here");
        if rounds.is_empty() {
            return Err(ProviderError::Transport("script exhausted".into()));
        }
        let round = rounds.remove(0);
        Ok(ChatReply::new(round.reply)
            .with_usage(round.prompt_tokens, round.completion_tokens)
            .served_by(GATEWAY, round.served_model))
    }
}

/// What a valid conclusion IS for this desk.
struct ResolutionSpec;

impl FinishSpec for ResolutionSpec {
    type Output = String;

    fn contract(&self) -> String {
        "\"resolution\":\"<the one-line answer the customer gets>\"".to_string()
    }

    fn validate(&self, value: &Value) -> Result<String, String> {
        value
            .get("resolution")
            .and_then(Value::as_str)
            .map(str::to_string)
            // The reason names the missing contract term and never echoes a model-supplied
            // value, it lands in a trusted, unfenced repair instruction.
            .ok_or_else(|| "the finish object must carry a string `resolution` field".to_string())
    }
}

/// A typed tool input: the model's JSON deserializes into a real struct before the handler
/// runs.
#[derive(Deserialize)]
struct TicketQuery {
    /// The ticket reference to pull prior contacts for.
    ticket: String,
}

/// The second typed tool's input.
#[derive(Deserialize)]
struct PolicyQuery {
    /// The product the refund window is being read for.
    sku: String,
}

/// Micro-currency rendered as currency: 1,000,000 micros is one unit, so `10_000` is one US
/// cent. Integer arithmetic throughout, money in a budget check never touches a float.
fn money(micros: u64) -> String {
    format!("${}.{:06}", micros / 1_000_000, micros % 1_000_000)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let pricing = desk_pricing();
    let script = served_rounds();

    // 1. Two spend ceilings, and they are not redundant. Tokens bound the SHAPE of the bill;
    //    cost bounds the bill. Only the cost ceiling notices that a round got more expensive
    //    per token. Cost enforcement needs declared pricing: with the default (FREE) table
    //    the accrued cost is always 0 and `max_cost_micros` can never fire.
    let bounds = Bounds::default()
        .with_pricing_table(pricing.clone())
        .with_max_cost_micros(CEILING_MICROS)
        .with_max_total_tokens(TOKEN_CEILING);

    // 2. The tool belt: allow-listed, typed, read-only.
    let registry = ToolRegistry::new()
        .register(TypedTool::new(
            "ticket_history",
            "ticket_history {\"ticket\": \"<ref>\"} → prior contacts on that ticket",
            json!({
                "type": "object",
                "properties": { "ticket": { "type": "string" } },
                "required": ["ticket"]
            }),
            |input: TicketQuery, _invocation| async move {
                Ok(json!({
                    "ticket": input.ticket,
                    "prior_contacts": 2,
                    "sentiment": "frustrated"
                }))
            },
        ))
        .register(TypedTool::new(
            "refund_policy",
            "refund_policy {\"sku\": \"<sku>\"} → the refund window for a product",
            json!({
                "type": "object",
                "properties": { "sku": { "type": "string" } },
                "required": ["sku"]
            }),
            |input: PolicyQuery, _invocation| async move {
                Ok(json!({
                    "sku": input.sku,
                    "refund_window_days": 30,
                    "restocking_fee": false
                }))
            },
        ));

    // 3. The session. `for_registry` scopes the protocol's bare-verb leniency to exactly
    //    what the registry will dispatch, so there is no second list to forget.
    let protocol = JsonProtocol::for_registry(ResolutionSpec, &registry);
    let system = format!(
        "You triage support tickets. Reply with EXACTLY ONE JSON object.\n{}",
        protocol.instructions(&registry.catalog())
    );
    let mut session = AgenticSession::new(
        SessionConfig::new(protocol).with_bounds(bounds),
        vec![
            Message::system(system),
            Message::user(
                "Ticket T-4471: the customer wants to return a keyboard bought six weeks ago.",
            ),
        ],
    );

    let provider = ScriptedDesk(Mutex::new(script.to_vec()));
    let caller = Caller::new("cost-governance-1");
    let recorder = InMemoryRecorder::new();
    let outcome = Runner::new(
        &provider,
        &registry,
        ChatParams::new(CONFIGURED_MODEL),
        RunContext::new(&caller, &recorder),
    )
    .run(&mut session)
    .await;

    // ---------------------------------------------------------------- what was configured
    println!("support desk, one ticket");
    println!("  configured model : {CONFIGURED_MODEL}");
    println!("  cost ceiling     : {}", money(CEILING_MICROS));
    println!("  token ceiling    : {TOKEN_CEILING}");
    println!(
        "  pricing declared : {}  (an undeclared table is FREE, and a cost ceiling over free \
         pricing never fires)",
        if pricing.is_free() { "no" } else { "yes" }
    );
    println!("\npricing table, micro-currency per 1,000 tokens, prompt / completion");
    for (model, rate) in &pricing.by_model {
        println!(
            "  {model:<24} {:>6} / {:<7}",
            rate.prompt_micros_per_1k, rate.completion_micros_per_1k
        );
    }
    let default_label = "(table default)";
    println!(
        "  {default_label:<24} {:>6} / {:<7}  <- what ANY model not named above bills at",
        pricing.default.prompt_micros_per_1k, pricing.default.completion_micros_per_1k
    );

    // -------------------------------------------------------- what the gateway then served
    println!("\nwhat the gateway actually served");
    let mut ledger = 0u64;
    for (index, round) in script.iter().enumerate() {
        // The same lookup the session performs, through the same public API: the rate is
        // resolved by the model the reply REPORTED, so this ledger cannot drift from what
        // the session billed.
        let rate = pricing.rate_for(Some(round.served_model));
        let cost = rate.cost_micros(round.prompt_tokens, round.completion_tokens);
        ledger = ledger.saturating_add(cost);
        // Derived, not asserted: whichever round happens to be served by an id the table
        // does not name is the one flagged, so this note cannot drift from the script.
        let marker = if pricing.by_model.contains_key(round.served_model) {
            ""
        } else {
            "  <- in no price list: billed at the table DEFAULT"
        };
        println!(
            "  round {}  {GATEWAY}/{:<22} {:>6} + {:>4} tok   {:>11}   running {}{marker}",
            index + 1,
            round.served_model,
            round.prompt_tokens,
            round.completion_tokens,
            money(cost),
            money(ledger)
        );
    }

    // ------------------------------------------------------------------------ the outcome
    let usage = outcome.usage();
    println!("\noutcome");
    match &outcome {
        RunOutcome::Finished { output, .. } => println!("  finished       : {output}"),
        RunOutcome::Stopped { reason, .. } => {
            println!("  stopped        : {reason}");
            println!(
                "  no conclusion  : the run stopped honestly rather than inventing one, the \
                 caller decides the fallback"
            );
        }
        RunOutcome::Failed { error, .. } => println!("  failed         : {error}"),
    }
    println!("  ceiling        : {}", money(CEILING_MICROS));
    println!(
        "  accrued        : {}   (the session's own figure; the ledger above recomposes it \
         from the same PricingTable and lands on {})",
        money(usage.cost_micros),
        money(ledger)
    );
    println!(
        "  overshoot      : {}   the ceiling gates the NEXT call, it cannot un-bill a reply \
         that already arrived",
        money(usage.cost_micros.saturating_sub(CEILING_MICROS))
    );
    println!(
        "  tokens         : {} of {TOKEN_CEILING}, the token ceiling was nowhere near firing, \
         so nothing but the COST ceiling saw the price change",
        usage.total_tokens()
    );

    // ------------------------------------------------- what a configured-model bill misses
    let understated = pricing
        .rate_for(Some(CONFIGURED_MODEL))
        .cost_micros(usage.prompt_tokens, usage.completion_tokens);
    // `checked_div` rather than a guarded divide: FREE pricing makes the understated figure
    // zero, and that is a real configuration, not an edge case to assume away.
    let ratio = usage.cost_micros.checked_div(understated).unwrap_or(0);
    println!("\nwhy cost is billed by the SERVED model, not the configured one");
    println!(
        "  billed at `{CONFIGURED_MODEL}` for every round : {}",
        money(understated)
    );
    println!(
        "  billed by the model each reply reported       : {}   ({ratio}x more)",
        money(usage.cost_micros)
    );
    println!("  the first figure is what a fallback-blind budget would have believed");

    println!("\nan unpriced model fails CLOSED, not to zero");
    println!(
        "  rate_for(\"{REMAPPED_MODEL}\") == the table default : {}",
        pricing.rate_for(Some(REMAPPED_MODEL)) == pricing.default
    );
    println!(
        "  rate_for(None), a reply that named no model at all  : {}",
        pricing.rate_for(None) == pricing.default
    );

    // ------------------------------------------------------------------- the audit trail
    println!("\naudit trail (a silent model change is a recorded fact, not a footnote)");
    for step in recorder.steps() {
        let note = step.note.unwrap_or_default();
        println!("  #{} [{:?}] {}, {note}", step.seq, step.kind, step.title);
    }

    // The verdict is read back off the outcome, never assumed: `stop_reason` is `None` on a
    // run that concluded, and this line has to stay true in that case too.
    let verdict = outcome.stop_reason().map_or_else(
        || "concluded before either ceiling fired".to_string(),
        |reason| format!("stopped on `{reason}`"),
    );
    println!(
        "\nproven: spend accrued at the rate of the model each reply reported, an unpriced \
         model billed at the table's declared default rather than at zero, and the run \
         {verdict}, the overshoot printed above is the one round that was already in flight."
    );
}
