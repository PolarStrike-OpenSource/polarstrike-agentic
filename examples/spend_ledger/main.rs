//! A realm whose per-run budget is respected by every run and whose *monthly* budget is
//! spent anyway, because a thousand runs each finishing inside a $5 ceiling spend $5,000,
//! and every one of them honestly reports itself within budget.
//!
//! Run it: `cargo run --features "client" --example spend_ledger`
//!
//! **Full explanation: `examples/spend_ledger/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::collections::BTreeMap;
use std::sync::Mutex;

use polarstrike_agentic::ledger::{LedgerVerdict, SpendLedger};
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use polarstrike_agentic::tool::tool_async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

/// What one triage run is allowed to spend. Generous on purpose: no single run below is
/// anywhere near it, which is the whole point.
const PER_RUN_TOKENS: u64 = 50_000;

/// What the realm is allowed to spend across *every* run this month.
const MONTHLY_TOKENS: u64 = 30_000;

/// The conclusion a triage run has to reach.
#[derive(Debug, Deserialize)]
struct Triage {
    verdict: String,
}

struct TriageSpec;

impl FinishSpec for TriageSpec {
    type Output = String;

    fn contract(&self) -> String {
        "\"verdict\":\"benign|suspicious\"".into()
    }

    fn validate(&self, value: &Value) -> Result<String, String> {
        let parsed: Triage =
            serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        match parsed.verdict.as_str() {
            "benign" | "suspicious" => Ok(parsed.verdict),
            other => Err(format!(
                "`verdict` must be benign or suspicious, got `{other}`"
            )),
        }
    }
}

/// A scripted endpoint that bills a fixed number of tokens per round, so the arithmetic in
/// the output is the example's evidence rather than a claim about it.
struct Desk {
    per_round: u64,
    script: Mutex<Vec<&'static str>>,
}

#[provider_async_trait]
impl Provider for Desk {
    fn id(&self) -> &str {
        "desk"
    }

    async fn chat(
        &self,
        params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut script = self.script.lock().expect("script lock");
        let reply = if script.is_empty() {
            r#"{"action":"conclude","verdict":"benign"}"#
        } else {
            script.remove(0)
        };
        Ok(ChatReply::new(reply)
            .with_usage(self.per_round, self.per_round / 4)
            .served_by(self.id(), &params.model))
    }
}

/// A read-only lookup, so each run does something before concluding.
struct Reputation;

#[tool_async_trait]
impl Tool for Reputation {
    fn name(&self) -> &str {
        "reputation"
    }

    fn catalog_line(&self) -> String {
        "reputation {\"host\": string} → the host's standing".into()
    }

    async fn invoke(&self, _input: &Value, _context: &ToolContext<'_>) -> Result<Value, ToolError> {
        Ok(json!({ "standing": "unremarkable" }))
    }
}

/// The realm's monthly budget, keyed by realm and surviving every run.
///
/// A real one is a row in a database; the shape is the same. `admit` charges what the run
/// spent since it last asked, then answers whether the next model call may happen.
#[derive(Default)]
struct MonthlyBudget {
    spent: Mutex<BTreeMap<String, u64>>,
    /// Purely so the transcript below can show what the ledger saw.
    log: Mutex<Vec<String>>,
}

impl MonthlyBudget {
    fn spent_by(&self, realm: &str) -> u64 {
        *self
            .spent
            .lock()
            .expect("ledger lock")
            .get(realm)
            .unwrap_or(&0)
    }
}

#[tool_async_trait]
impl SpendLedger for MonthlyBudget {
    async fn admit(&self, caller: &Caller, since_last_call: Usage) -> LedgerVerdict {
        let realm = caller.realm().unwrap_or("anonymous").to_string();
        let total = {
            let mut spent = self.spent.lock().expect("ledger lock");
            let entry = spent.entry(realm.clone()).or_insert(0);
            *entry = entry.saturating_add(since_last_call.total_tokens());
            *entry
        };
        self.log.lock().expect("log lock").push(format!(
            "  admit  run={:<9} charged {:>6} → {:>6}/{} for `{realm}`",
            caller.run_id(),
            since_last_call.total_tokens(),
            total,
            MONTHLY_TOKENS
        ));
        if total >= MONTHLY_TOKENS {
            LedgerVerdict::deny(format!(
                "realm `{realm}` has spent {total} of its {MONTHLY_TOKENS}-token month"
            ))
        } else {
            LedgerVerdict::Allow
        }
    }

    async fn settle(&self, caller: &Caller, since_last_call: Usage) {
        let realm = caller.realm().unwrap_or("anonymous").to_string();
        let total = {
            let mut spent = self.spent.lock().expect("ledger lock");
            let entry = spent.entry(realm.clone()).or_insert(0);
            *entry = entry.saturating_add(since_last_call.total_tokens());
            *entry
        };
        self.log.lock().expect("log lock").push(format!(
            "  settle run={:<9} charged {:>6} → {:>6}/{} for `{realm}`",
            caller.run_id(),
            since_last_call.total_tokens(),
            total,
            MONTHLY_TOKENS
        ));
    }
}

/// One triage run under both ceilings.
async fn triage(
    run_id: &str,
    ledger: &MonthlyBudget,
    recorder: &InMemoryRecorder,
) -> RunOutcome<String> {
    let provider = Desk {
        per_round: 4_000,
        script: Mutex::new(vec![
            r#"{"action":"tool","tool":"reputation","input":{"host":"web-02"}}"#,
            r#"{"action":"conclude","verdict":"benign"}"#,
        ]),
    };
    let caller = Caller::new(run_id).with_realm("acme");
    AgenticBuilder::new(
        &provider,
        ChatParams::new("desk-mini"),
        TriageSpec,
        RunContext::new(&caller, recorder),
    )
    .instructions("Triage the host. Look up its reputation, then conclude.")
    .tool(Reputation)
    .with_bounds(Bounds::default().with_max_total_tokens(PER_RUN_TOKENS))
    .with_spend_ledger(ledger)
    .ask("is web-02 compromised?")
    .await
}

#[tokio::main]
async fn main() {
    println!("== the per-run ceiling every run respects ==");
    println!("  per-run budget : {PER_RUN_TOKENS} tokens");
    println!("  monthly budget : {MONTHLY_TOKENS} tokens for the whole realm\n");

    let ledger = MonthlyBudget::default();
    let recorder = InMemoryRecorder::new();

    for run in 1..=4 {
        let run_id = format!("triage-{run}");
        let outcome = triage(&run_id, &ledger, &recorder).await;
        let (label, spent) = match &outcome {
            RunOutcome::Finished { output, usage, .. } => {
                (format!("finished `{output}`"), usage.total_tokens())
            }
            RunOutcome::Stopped { reason, usage, .. } => {
                (format!("STOPPED, {reason}"), usage.total_tokens())
            }
            RunOutcome::Failed { error, usage, .. } => {
                (format!("failed, {error}"), usage.total_tokens())
            }
        };
        let note = if spent == 0 {
            "it never made a model call: the ledger refused before the first one".to_string()
        } else {
            format!("this run spent {spent} tokens, well under its {PER_RUN_TOKENS}-token ceiling")
        };
        println!("run {run}: {label}\n        {note}");
    }

    println!("\n== what the ledger saw ==");
    for line in ledger.log.lock().expect("log lock").iter() {
        println!("{line}");
    }

    println!("\n== the audit trail says WHY the run stopped ==");
    for step in recorder
        .steps()
        .iter()
        .filter(|step| step.title.contains("ledger"))
    {
        println!(
            "  [{}] {}, {}",
            step.source,
            step.title,
            step.note.as_deref().unwrap_or("")
        );
    }

    // The claims above, asserted rather than narrated. `expected-output.txt` already pins
    // every printed line; these pin the reasoning behind them, so a change that keeps the
    // shape of the output while breaking the property still fails here.
    assert_eq!(
        ledger.spent_by("acme"),
        MONTHLY_TOKENS,
        "the realm's month must be exactly spent, not approximately"
    );
    assert!(
        recorder
            .steps()
            .iter()
            .any(|step| step.source == "driver" && step.title.contains("ledger")),
        "the refusal must be a DRIVER note in the durable trail: the kernel did not observe it"
    );

    println!(
        "\nProven: every run finished inside its own {PER_RUN_TOKENS}-token ceiling and \
         reported itself within budget.\nThe realm still ran out of month, because nothing \
         in a per-run bound outlives a run, `acme` has now spent {} of {MONTHLY_TOKENS}.\n\
         The ledger is consulted BEFORE each model call, so the refused run never made one; \
         the refusal is\na driver note in the trail rather than a fabricated conclusion.",
        ledger.spent_by("acme")
    );
}
