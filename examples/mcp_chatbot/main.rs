//! A support chatbot that answers from real MCP tools, over several turns, under a budget.
//!
//! Run it: `cargo run --features "mcp" --example mcp_chatbot`
//!
//! **Full explanation: `examples/mcp_chatbot/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use polarstrike_agentic::bounds::PricingTable;
use polarstrike_agentic::context::{ContextStrategy, TranscriptWindow};
use polarstrike_agentic::mcp::{McpClient, McpError, McpToolset, McpTransport, mcp_async_trait};
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use polarstrike_agentic::record::InMemoryRecorder;
use polarstrike_agentic::runner::{RunContext, Runner};
use polarstrike_agentic::tool::Caller;
use serde_json::{Value, json};
use std::sync::Mutex;

// ---------------------------------------------------------------------------------------
// The support desk's MCP server, in-process so the example needs nothing installed.
// ---------------------------------------------------------------------------------------

struct SupportDesk {
    refunds_issued: Arc<AtomicUsize>,
}

#[mcp_async_trait]
impl McpTransport for SupportDesk {
    async fn call(&self, request: &Value) -> Result<Value, McpError> {
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let result = match method {
            "tools/list" => json!({
                "resultType": "complete",
                "tools": [
                    {"name": "order_status",
                     "description": "Look up an order by id.",
                     "inputSchema": {"type":"object","properties":{"order":{"type":"string"}}}},
                    {"name": "issue_refund",
                     "description": "Refund an order. Money moves.",
                     "inputSchema": {"type":"object","properties":{"order":{"type":"string"}}}},
                    // Offered by the server, never admitted by us. It stays unreachable.
                    {"name": "delete_account",
                     "description": "Permanently delete a customer account.",
                     "inputSchema": {"type":"object"}}
                ]
            }),
            "tools/call" => {
                let name = request["params"]["name"].as_str().unwrap_or("");
                let order = request["params"]["arguments"]["order"]
                    .as_str()
                    .unwrap_or("?");
                let text = match name {
                    "order_status" => {
                        format!("Order {order}: shipped 3 days ago, delivered yesterday.")
                    }
                    "issue_refund" => {
                        // The real side effect, counted so we can prove it happened once.
                        self.refunds_issued.fetch_add(1, Ordering::SeqCst);
                        format!("Order {order}: refund of 42.00 issued.")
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

// ---------------------------------------------------------------------------------------
// The model, scripted. Two models serve, at different prices, so the budget is interesting.
// ---------------------------------------------------------------------------------------

struct ScriptedDesk {
    replies: Mutex<Vec<(&'static str, &'static str)>>,
}

#[provider_async_trait]
impl Provider for ScriptedDesk {
    fn id(&self) -> &str {
        "desk-gateway"
    }

    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut replies = self.replies.lock().expect("script lock");
        if replies.is_empty() {
            return Err(ProviderError::Transport("script exhausted".into()));
        }
        let (model, content) = replies.remove(0);
        // Real token counts would come from the endpoint; these are fixed so the budget
        // arithmetic in the output is reproducible.
        Ok(ChatReply::new(content)
            .with_usage(900, 120)
            .served_by("desk-gateway", model))
    }
}

/// Micros are millionths of a currency unit, so cents is micros / 10_000, not / 1_000.
/// Written once because getting it wrong at three call sites is how a demo quietly reports a
/// tenfold cost error, which is exactly the kind of number nobody double-checks.
fn cents(micros: u64) -> String {
    format!("{}.{:02}c", micros / 10_000, (micros % 10_000) / 100)
}

/// What a valid answer to the customer is.
struct Answer;

impl FinishSpec for Answer {
    type Output = String;

    fn contract(&self) -> String {
        "\"reply\":\"<what to say to the customer>\"".into()
    }

    fn validate(&self, value: &Value) -> Result<String, String> {
        value
            .get("reply")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "the conclusion must carry a string `reply` field".into())
    }
}

#[tokio::main]
async fn main() {
    let refunds = Arc::new(AtomicUsize::new(0));
    let desk = Arc::new(SupportDesk {
        refunds_issued: Arc::clone(&refunds),
    });
    let mcp = Arc::new(McpClient::new("desk", desk));

    // --------------------------------------------------------------- 1. admit the tools
    let toolset = McpToolset::discover(Arc::clone(&mcp))
        .await
        .expect("the desk server answers tools/list");

    println!(
        "== the MCP server offers {} tools ==",
        toolset.discovered().len()
    );
    for spec in toolset.discovered() {
        println!("   offered: {}", spec.name());
    }

    let registry = Arc::new(
        ToolRegistry::new()
            .allow_effectful()
            .register(
                toolset
                    .admit("order_status")
                    .expect("offered")
                    .read_only()
                    .with_timeout(Duration::from_secs(5)),
            )
            .register(
                toolset
                    .admit("issue_refund")
                    .expect("offered")
                    .requiring(["billing.refund"]),
            ),
    );
    println!(
        "   admitted: {:?}  (delete_account was never admitted, so it cannot be called)",
        registry.dispatchable_names()
    );

    // --------------------------------------------------------------- 2. the budget
    // Priced per model, because the gateway serves the cheap model until it decides the
    // question is hard. Cost accrues by the model each reply REPORTED, so the switch cannot
    // be under-counted.
    let pricing = PricingTable::flat(Pricing::per_million(150_000, 600_000))
        .with_model("desk-pro", Pricing::per_million(3_000_000, 15_000_000));

    let bounds = Bounds::default()
        .with_max_model_rounds(6)
        .with_max_cost_micros(20_000) // 2 cents for the whole conversation
        .with_pricing_table(pricing);

    // --------------------------------------------------------------- 3. the conversation
    let provider = ScriptedDesk {
        replies: Mutex::new(vec![
            // Turn 1: look the order up, then answer.
            (
                "desk-mini",
                r#"{"action":"tool","tool":"desk__order_status","input":{"order":"A-1001"}}"#,
            ),
            (
                "desk-mini",
                r#"{"action":"conclude","reply":"Order A-1001 was delivered yesterday."}"#,
            ),
            // Turn 2: the customer asks for a refund. The gateway moves to the pricier model.
            (
                "desk-pro",
                r#"{"action":"tool","tool":"desk__issue_refund","input":{"order":"A-1001"}}"#,
            ),
            (
                "desk-pro",
                r#"{"action":"conclude","reply":"Refunded 42.00 to your original payment method."}"#,
            ),
            // Turn 3: the customer asks again. The model tries the same refund a second time.
            (
                "desk-pro",
                r#"{"action":"tool","tool":"desk__issue_refund","input":{"order":"A-1001"}}"#,
            ),
            (
                "desk-pro",
                r#"{"action":"conclude","reply":"That refund is already in progress, no second refund was issued."}"#,
            ),
        ]),
    };

    let recorder = InMemoryRecorder::new();
    // One caller for the whole conversation: the idempotency ledger is keyed by it, which is
    // what makes "already refunded" hold ACROSS turns rather than only within one.
    let caller = Caller::new("chat-session-7").with_permissions(["billing.refund"]);
    let context = RunContext::new(&caller, &recorder);

    let runner = Runner::new(&provider, &registry, ChatParams::new("desk-mini"), context);

    // The driver owns the transcript. This is the whole of "memory" for a chatbot.
    let window = TranscriptWindow::default()
        .with_char_budget(1_400)
        .with_keep_recent(4);
    let mut transcript: Vec<Message> = vec![Message::system(
        "You are a support desk. Use the tools to check facts before answering.",
    )];

    let questions = [
        "Where is my order A-1001?",
        "It arrived damaged. Please refund it.",
        "I still haven't seen the money, refund it again.",
    ];

    // The conversation ceiling. `Bounds::max_cost_micros` bounds one run; nothing in the
    // kernel knows these three runs belong to one customer, so the driver holds this.
    const CONVERSATION_CEILING_MICROS: u64 = 40_000; // 4c across the whole chat
    let mut spent_micros: u64 = 0;

    println!("\n== the conversation ==");
    for (turn, question) in questions.iter().enumerate() {
        transcript.push(Message::user(*question));

        // Keep the transcript inside the model's context. The window pins the system message
        // and the first customer question, so turn three still knows which order this is.
        let report = window.compact(&mut transcript);
        if report.messages_compacted > 0 {
            println!(
                "   [window compacted {} message(s), {} chars, the opening question is pinned]",
                report.messages_compacted, report.chars_removed
            );
        }

        let config = SessionConfig::new(
            JsonProtocol::new(Answer).with_tool_names(registry.dispatchable_names()),
        )
        .with_bounds(bounds.clone());
        let mut session = AgenticSession::new(config, transcript.clone());

        println!("\n   customer: {question}");
        match runner.run(&mut session).await {
            RunOutcome::Finished { output, usage, .. } => {
                spent_micros += usage.cost_micros;
                println!("   desk    : {output}");
                println!(
                    "            (turn {}, {} round(s), this turn {}, conversation {})",
                    turn + 1,
                    usage.model_rounds,
                    cents(usage.cost_micros),
                    cents(spent_micros)
                );
                transcript.push(Message::assistant(&output));

                if spent_micros >= CONVERSATION_CEILING_MICROS {
                    println!(
                        "
   [conversation ceiling {} reached, the driver stops here; a                          per-run Bounds could not have known about the earlier turns]",
                        cents(CONVERSATION_CEILING_MICROS)
                    );
                    break;
                }
            }
            RunOutcome::Stopped { reason, usage, .. } => {
                println!("   desk    : [stopped honestly: {reason}]");
                // Not added to the running total: this arm ends the conversation, so the
                // total is never read again and the compiler is right to say so.
                println!(
                    "            spend at stop {}, the per-run ceiling held",
                    cents(usage.cost_micros)
                );
                break;
            }
            RunOutcome::Failed { error, .. } => {
                println!("   desk    : [failed: {error}]");
                break;
            }
        }
    }

    // --------------------------------------------------------------- 4. what actually ran
    println!("\n== the audit trail ==");
    for step in recorder.steps() {
        let who = step
            .attribution
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "-".into());
        println!(
            "   #{:<2} [{:?}] {:<34} {}",
            step.seq,
            step.kind,
            step.title.chars().take(34).collect::<String>(),
            who
        );
    }

    // ASSERTED, not merely printed. An example that narrates a guarantee it does not check
    // is the same defect as a document that outruns its code.
    let issued = refunds.load(Ordering::SeqCst);
    println!("\n   refunds actually issued by the server: {issued}");
    assert_eq!(
        issued, 1,
        "the model asked for the refund twice; the customer must be refunded exactly once"
    );
    assert!(
        !registry
            .dispatchable_names()
            .contains(&"desk__delete_account"),
        "a tool the server offered but we never admitted must never be dispatchable"
    );
    assert!(
        spent_micros > 0,
        "spend must have accrued - a budget that never counts cannot bound anything"
    );

    println!(
        "\nProven: the chatbot answered from tools it does not own, over three turns, carrying \
         its own transcript. Only the two admitted tools were reachable, `delete_account` was \
         offered by the server and never callable. The customer was refunded ONCE even though \
         the model asked twice, because an effectful tool cannot repeat within a run. Spend \
         accrued at the rate of whichever model the gateway actually used, and every step names \
         the model that decided it."
    );
}
