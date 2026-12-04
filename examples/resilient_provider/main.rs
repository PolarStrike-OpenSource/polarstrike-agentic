//! Keeping a support desk answering while its preferred model region is down: one transport
//! stack, retry, failover, request spacing, response cache, hardened so a blip is invisible
//! to the run, an outage costs one failover, and re-opening the same ticket costs nothing.
//!
//! Run it: `cargo run --features "client" --example resilient_provider`
//!
//! **Full explanation: `examples/resilient_provider/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

/// The preferred endpoint, the one that is mid-outage in this run.
const PRIMARY: &str = "primary-region";

/// The standby endpoint that ends up serving every round.
const SECONDARY: &str = "secondary-region";

/// The model both endpoints run. Attribution names the *endpoint*, so the record says which
/// one actually served, a decorator never answers for the transport underneath it.
const MODEL: &str = "triage-pro";

/// The minimum interval between call starts the spacing layer enforces.
const SPACING: Duration = Duration::from_millis(60);

/// Run 1's token ceiling: room to spare.
const GENEROUS_TOKENS: u64 = 20_000;

/// Run 1's cost ceiling, in micro-currency.
const GENEROUS_MICROS: u64 = 100_000;

/// Run 2's token ceiling, deliberately set below what run 1 actually spent.
const TIGHT_TOKENS: u64 = 3_000;

/// Run 2's cost ceiling, likewise below run 1's bill.
const TIGHT_MICROS: u64 = 5_000;

/// One scripted transport outcome.
#[derive(Clone, Copy)]
enum Canned {
    /// A transient connection reset: retryable, and the run must never see it.
    Blip,
    /// A reply the endpoint serves, with the token counts it reports.
    Reply {
        /// The raw assistant content, one JSON action object.
        content: &'static str,
        /// Prompt tokens the endpoint reported.
        prompt_tokens: u64,
        /// Completion tokens the endpoint reported.
        completion_tokens: u64,
    },
}

/// What the standby endpoint does, in order: one blip, then three served rounds.
fn secondary_script() -> Vec<Canned> {
    vec![
        Canned::Blip,
        Canned::Reply {
            content: r#"{"action":"tool","tool":"order_lookup","input":{"order":"A-1001"}}"#,
            prompt_tokens: 1_400,
            completion_tokens: 90,
        },
        Canned::Reply {
            content: r#"{"action":"tool","tool":"order_lookup","input":{"order":"A-1002"}}"#,
            prompt_tokens: 2_100,
            completion_tokens: 110,
        },
        Canned::Reply {
            content: r#"{"action":"conclude","answer":"A-1001 shipped with polar-post; A-1002 is still packing."}"#,
            prompt_tokens: 2_600,
            completion_tokens: 140,
        },
    ]
}

/// The preferred endpoint, mid-outage: every call answers HTTP 503.
struct DownEndpoint {
    /// How often the wire was actually touched. Shared, because the endpoint is moved into
    /// the decorator stack and the ledger still has to read it afterwards.
    calls: Arc<AtomicU32>,
}

#[provider_async_trait]
impl Provider for DownEndpoint {
    fn id(&self) -> &str {
        PRIMARY
    }

    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Err(ProviderError::Status {
            status: 503,
            body: "region unavailable".into(),
        })
    }
}

/// The standby endpoint: it owes one transient reset, then serves its scripted replies.
struct ScriptedEndpoint {
    /// Remaining scripted outcomes, consumed front to back.
    script: Mutex<Vec<Canned>>,
    /// How often the wire was touched (blips included).
    calls: Arc<AtomicU32>,
    /// How many of those calls produced a reply.
    served: Arc<AtomicU32>,
}

#[provider_async_trait]
impl Provider for ScriptedEndpoint {
    fn id(&self) -> &str {
        SECONDARY
    }

    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        // Take the next outcome and drop the guard before anything else: a lock held across
        // an await is how a decorator stack deadlocks itself.
        let next = {
            let mut script = self
                .script
                .lock()
                .expect("the scripted endpoint lock is only taken here");
            if script.is_empty() {
                None
            } else {
                Some(script.remove(0))
            }
        };
        match next {
            None => Err(ProviderError::Transport("script exhausted".into())),
            Some(Canned::Blip) => Err(ProviderError::Transport("connection reset by peer".into())),
            Some(Canned::Reply {
                content,
                prompt_tokens,
                completion_tokens,
            }) => {
                self.served.fetch_add(1, Ordering::Relaxed);
                Ok(ChatReply::new(content)
                    .with_usage(prompt_tokens, completion_tokens)
                    // The reply says which ENDPOINT served it. Every decorator above passes
                    // this through untouched, so the run record names the transport rather
                    // than the wrapper closest to the caller.
                    .served_by(SECONDARY, MODEL))
            }
        }
    }
}

/// What a valid conclusion IS for this desk.
struct AnswerSpec;

impl FinishSpec for AnswerSpec {
    type Output = String;

    fn contract(&self) -> String {
        "\"answer\":\"<the one-line answer the customer gets>\"".to_string()
    }

    fn validate(&self, value: &Value) -> Result<String, String> {
        value
            .get("answer")
            .and_then(Value::as_str)
            .map(str::to_string)
            // The reason names the missing contract term and never echoes a model-supplied
            // value, it lands in a trusted, unfenced repair instruction.
            .ok_or_else(|| "the finish object must carry a string `answer` field".to_string())
    }
}

/// A typed tool input: the model's JSON deserializes into a real struct before the handler
/// runs.
#[derive(Deserialize)]
struct OrderQuery {
    /// The order reference to look up.
    order: String,
}

/// Micro-currency rendered as currency: 1,000,000 micros is one unit, so `10_000` is one US
/// cent.
fn money(micros: u64) -> String {
    format!("${}.{:06}", micros / 1_000_000, micros % 1_000_000)
}

/// The tool belt: allow-listed, typed, read-only, and deterministic, so the two runs build
/// byte-identical transcripts and the cache can actually hit.
fn desk_tools() -> ToolRegistry {
    ToolRegistry::new().register(TypedTool::new(
        "order_lookup",
        "order_lookup {\"order\": \"<ref>\"} → the current status of one order",
        json!({
            "type": "object",
            "properties": { "order": { "type": "string" } },
            "required": ["order"]
        }),
        |input: OrderQuery, _invocation| async move {
            let status = if input.order.ends_with('1') {
                "shipped"
            } else {
                "packing"
            };
            Ok(json!({ "order": input.order, "status": status, "carrier": "polar-post" }))
        },
    ))
}

/// One full triage over the hardened stack: same instructions, same ticket, same tools,
/// only the budget envelope differs between calls.
async fn triage(
    stack: &dyn Provider,
    registry: &ToolRegistry,
    bounds: Bounds,
    run_id: &str,
) -> RunOutcome<String> {
    let protocol = JsonProtocol::for_registry(AnswerSpec, registry);
    let system = format!(
        "You are a support desk. Reply with EXACTLY ONE JSON object.\n{}",
        protocol.instructions(&registry.catalog())
    );
    let mut session = AgenticSession::new(
        SessionConfig::new(protocol).with_bounds(bounds),
        vec![
            Message::system(system),
            Message::user("Where are orders A-1001 and A-1002?"),
        ],
    );
    let caller = Caller::new(run_id);
    let recorder = DiscardRecorder;
    Runner::new(
        stack,
        registry,
        ChatParams::new(MODEL),
        RunContext::new(&caller, &recorder),
    )
    .run(&mut session)
    .await
}

/// Print one run's outcome and, the point of the example, its gated totals beside its
/// ungated cached tokens.
fn report(outcome: &RunOutcome<String>, elapsed_ms: u128) {
    match outcome {
        RunOutcome::Finished { output, .. } => println!("  outcome        : finished, {output}"),
        RunOutcome::Stopped { reason, .. } => println!("  outcome        : stopped, {reason}"),
        RunOutcome::Failed { error, .. } => println!("  outcome        : failed, {error}"),
    }
    let served: Vec<String> = outcome
        .attributions()
        .iter()
        .map(ToString::to_string)
        .collect();
    println!("  served by      : {}", served.join(", "));
    let usage = outcome.usage();
    println!(
        "  spent tokens   : {} prompt + {} completion = {}   <- what the ceilings gate",
        usage.prompt_tokens,
        usage.completion_tokens,
        usage.total_tokens()
    );
    println!(
        "  cached tokens  : {}                              <- reported, never gated",
        usage.cached_tokens
    );
    println!(
        "  observed       : {}   (spent + cached: the figure for capacity planning)",
        usage.observed_tokens()
    );
    println!("  cost           : {}", money(usage.cost_micros));
    println!("  wall clock     : {elapsed_ms} ms");
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let primary_calls = Arc::new(AtomicU32::new(0));
    let secondary_calls = Arc::new(AtomicU32::new(0));
    let secondary_served = Arc::new(AtomicU32::new(0));

    // Each endpoint carries its OWN retry budget, inside the chain: a blip is absorbed where
    // it happened, and only an endpoint that is genuinely down costs a failover. A 1 ms base
    // delay keeps the example instant; production leaves the 500 ms default alone.
    let chain = FallbackProvider::new(vec![
        Arc::new(
            RetryProvider::new(DownEndpoint {
                calls: Arc::clone(&primary_calls),
            })
            .with_base_delay(Duration::from_millis(1)),
        ) as Arc<dyn Provider>,
        Arc::new(
            RetryProvider::new(ScriptedEndpoint {
                script: Mutex::new(secondary_script()),
                calls: Arc::clone(&secondary_calls),
                served: Arc::clone(&secondary_served),
            })
            .with_base_delay(Duration::from_millis(1)),
        ) as Arc<dyn Provider>,
    ]);

    // The namespace partitions the key space per realm. The transcript is already in the
    // key, so a cross-realm hit needs two realms to send byte-identical transcripts, which
    // a templated system prompt with no realm-specific grounding produces exactly.
    let cache: Arc<dyn ResponseCache> = Arc::new(InMemoryCache::new(64));
    let stack = CachedProvider::new(RateLimitedProvider::new(chain, SPACING), cache)
        .with_namespace("realm-42");

    let registry = desk_tools();
    let rate = Pricing::per_million(3_000_000, 15_000_000);

    // Run 1: cold cache, a budget with room to spare.
    let generous = Bounds::default()
        .with_pricing(rate)
        .with_max_total_tokens(GENEROUS_TOKENS)
        .with_max_cost_micros(GENEROUS_MICROS);
    let started = Instant::now();
    let first = triage(&stack, &registry, generous, "resilient-run-1").await;
    let first_ms = started.elapsed().as_millis();
    // Snapshot the wire counters between the runs, so what run 2 costs on the network below
    // is MEASURED rather than asserted.
    let primary_after_first = primary_calls.load(Ordering::Relaxed);
    let secondary_after_first = secondary_calls.load(Ordering::Relaxed);

    // Run 2: the SAME ticket, re-opened. The budget is now far too small to have paid for
    // this work, but every round is a cache hit, so it spends nothing and finishes anyway.
    let tight = Bounds::default()
        .with_pricing(rate)
        .with_max_total_tokens(TIGHT_TOKENS)
        .with_max_cost_micros(TIGHT_MICROS);
    let started = Instant::now();
    let second = triage(&stack, &registry, tight, "resilient-run-2").await;
    let second_ms = started.elapsed().as_millis();

    println!(
        "run 1, cold cache, ceilings of {GENEROUS_TOKENS} tokens / {}",
        money(GENEROUS_MICROS)
    );
    report(&first, first_ms);

    println!(
        "\nrun 2, SAME ticket, warm cache, ceilings of {TIGHT_TOKENS} tokens / {}, too small \
         to have paid for run 1",
        money(TIGHT_MICROS)
    );
    report(&second, second_ms);

    let primary_total = primary_calls.load(Ordering::Relaxed);
    let secondary_total = secondary_calls.load(Ordering::Relaxed);
    let secondary_replies = secondary_served.load(Ordering::Relaxed);
    println!("\ntransport ledger, both runs, one shared stack");
    println!(
        "  {PRIMARY:<18} {primary_total} wire call(s), 0 served   HTTP 503 every time; its own \
         retry budget went first, then failover moved on"
    );
    println!(
        "  {SECONDARY:<18} {secondary_total} wire call(s), {secondary_replies} served   {} \
         transient reset(s) absorbed by retry, which the run never saw",
        secondary_total.saturating_sub(secondary_replies)
    );
    println!(
        "  run 2 added {} wire call(s) across both endpoints, and skipped the {} ms spacing \
         wait the cache sits in front of",
        primary_total
            .saturating_sub(primary_after_first)
            .saturating_add(secondary_total.saturating_sub(secondary_after_first)),
        SPACING.as_millis()
    );

    println!("\nattribution survives every layer");
    println!(
        "  the `served by` lines above come from ChatReply::provider / ChatReply::model, so \
         they name the endpoint that answered, never the cache, the spacing gate, the retry \
         budget or the failover chain wrapped around it"
    );
    println!(
        "  run 2's replies came from the cache and carry the ORIGINAL call's attribution \
         unchanged, so a replayed run cannot claim to have called something it did not"
    );

    println!("\nwhy cached tokens are reported but NOT gated");
    println!(
        "  run 2 spent {} token(s) against its {TIGHT_TOKENS}-token ceiling while observing {}.",
        second.usage().total_tokens(),
        second.usage().observed_tokens()
    );
    // Read back off the script rather than quoted from it: what a gated replay would have
    // reached by the end of its second round.
    let first_two_rounds: u64 = secondary_script()
        .into_iter()
        .filter_map(|canned| match canned {
            Canned::Reply {
                prompt_tokens,
                completion_tokens,
                ..
            } => Some(prompt_tokens + completion_tokens),
            Canned::Blip => None,
        })
        .take(2)
        .sum();
    println!(
        "  The ceiling gates the first figure. Gate the second instead and this replay reaches \
         {first_two_rounds} tokens by the end of its second round, past the {TIGHT_TOKENS} \
         ceiling, and stops before it can answer: a run halted by spend that never happened, \
         which would leave the cache buying latency and nothing else."
    );

    println!(
        "\nproven: the ledger above is the evidence, not the prose, a downed region and a \
         transient reset reached the run as latency and nothing more, the replay's added wire \
         calls are counted rather than claimed, and its tokens landed outside every total the \
         ceilings check."
    );
}
