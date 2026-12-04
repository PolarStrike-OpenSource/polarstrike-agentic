//! # polarstrike-agentic
//!
//! A security-first agentic AI framework for Rust.
//!
//! The kernel is **sans-IO**: an [`AgenticSession`](session::AgenticSession) is a pure,
//! resumable state machine that tells its driver what to do next, call the model, run a
//! tool, or stop, and the driver owns every network call. That one decision buys:
//!
//! - **Testability**, the full reasoning loop runs in unit tests with scripted replies.
//! - **Split execution**, inference can run on a remote worker (e.g. an air-gapped GPU
//!   node) while the authority that owns prompts, tools, validation, and disposition
//!   stays central: the session *is* the relay protocol.
//! - **Resumability**, session state is data, not a call stack: a
//!   [`SessionCheckpoint`](session::SessionCheckpoint) serializes it, budgets included.
//!
//! Design pillars, in priority order:
//!
//! 1. **Evidence is untrusted.** Content carries a [`Provenance`](content::Provenance)
//!    tier; untrusted material is fenced before it enters a prompt, and model output can
//!    only ever *request* an allow-listed action, free text never drives the loop.
//! 2. **Bounded by construction.** Every session runs under [`Bounds`](bounds::Bounds)
//!    (model rounds, tool invocations, repair strikes, wall clock, step cap, result bytes,
//!    reply bytes, and cumulative tokens and cost). Exhaustion is an honest
//!    [`StopReason`](bounds::StopReason), a fabricated conclusion is unrepresentable.
//! 3. **Every step is a record.** The session emits [`StepRecord`](step::StepRecord)s,
//!    the durable audit trail that makes an autonomous run reviewable after the fact.
//! 4. **Schema-validated outcomes.** A [`FinishSpec`](protocol::FinishSpec) defines what
//!    a valid conclusion *is*; anything else is a protocol violation with bounded repair.
//!
//! # Quick start (the kernel, fully offline)
//!
//! The whole reasoning loop runs without any network, here a "model reply" is a
//! scripted string, which is exactly how the loop is unit-tested and relayed:
//!
//! ```
//! use polarstrike_agentic::prelude::*;
//! use serde_json::Value;
//!
//! // 1. Define what a valid conclusion IS. Anything else = bounded repair.
//! struct Answer;
//! impl FinishSpec for Answer {
//!     type Output = String;
//!     fn contract(&self) -> String {
//!         "\"answer\": \"<one sentence>\"".into()
//!     }
//!     fn validate(&self, value: &Value) -> Result<String, String> {
//!         value
//!             .get("answer")
//!             .and_then(Value::as_str)
//!             .map(str::to_string)
//!             // The reason feeds the repair prompt, so the model learns WHAT to fix.
//!             // Name the violated term; never echo a model-supplied value here.
//!             .ok_or_else(|| "the conclusion must carry a string `answer` field".into())
//!     }
//! }
//!
//! # fn main() -> Result<(), SessionError> {
//! // 2. A session = protocol + budgets over an explicit transcript.
//! let config = SessionConfig::new(JsonProtocol::new(Answer))
//!     .with_bounds(Bounds { max_model_rounds: 3, ..Bounds::default() })
//!     .with_prompt_version("sky/v1");
//! let mut session = AgenticSession::new(config, vec![
//!     Message::system("You answer questions about the sky."),
//!     Message::user("Why is the sky blue?"),
//! ]);
//!
//! // 3. Drive it: the session decides, the driver does IO (none needed here).
//! assert!(matches!(session.start(), Turn::CallModel { .. }));
//! let turn = session.feed_model_reply(
//!     ModelReply::new(r#"{"action":"conclude","answer":"Rayleigh scattering."}"#, 10, 5)
//!         .with_attribution(Attribution::new("gpt-4o-mini", "openai")),
//! )?;
//! match turn {
//!     Turn::Finished { output } => assert_eq!(output, "Rayleigh scattering."),
//!     _ => unreachable!("a valid conclusion finishes the session"),
//! }
//!
//! // 4. The run left a trail that says what produced it.
//! let steps = session.drain_steps();
//! assert_eq!(steps[0].prompt_version.as_deref(), Some("sky/v1"));
//! assert_eq!(steps[0].attribution.as_ref().unwrap().to_string(), "openai/gpt-4o-mini");
//! # Ok(())
//! # }
//! ```
//!
// The paragraph below names client-ring items. Under `--no-default-features` those modules do
// not exist, so intra-doc links to them dangle and `RUSTDOCFLAGS=-D warnings` fails the
// kernel-only docs build, a configuration this crate explicitly supports and its gate builds. The
// text is therefore written twice: linked where the targets exist, plain where they do not.
// Prose that mentions a gated item must be gated the same way the item is.
#![cfg_attr(
    feature = "client",
    doc = "With the default `client` feature, [`runner::Runner`] drives this same loop against a"
)]
#![cfg_attr(
    feature = "client",
    doc = "real [`provider::Provider`] and [`tool::ToolRegistry`], see `examples/minimal_loop/main.rs`."
)]
#![cfg_attr(
    feature = "client",
    doc = "Two things it requires and does not default: a [`tool::Caller`] (whose authority the"
)]
#![cfg_attr(
    feature = "client",
    doc = "run carries) and a [`record::Recorder`] (where the trail goes), bundled as a"
)]
#![cfg_attr(feature = "client", doc = "[`runner::RunContext`].")]
#![cfg_attr(
    not(feature = "client"),
    doc = "With the `client` feature (on by default) a `Runner` drives this same loop against a"
)]
#![cfg_attr(
    not(feature = "client"),
    doc = "real `Provider` and `ToolRegistry`, see `examples/minimal_loop/main.rs`. Two things it"
)]
#![cfg_attr(
    not(feature = "client"),
    doc = "requires and does not default: a `Caller` (whose authority the run carries) and a"
)]
#![cfg_attr(
    not(feature = "client"),
    doc = "`Recorder` (where the trail goes), bundled as a `RunContext`."
)]
#![deny(missing_docs)]
// The three ways a doc link can be wrong, all denied for the same reason `missing_docs` is:
// the rustdoc IS the reference for this crate, and a link that goes nowhere is discovered by
// a reader who then has to search for the item by hand. Seventeen of these had accumulated -
// a `Fence` that moved module, a `project_stream` that was renamed to `stream_projector`, a
// public page linking to a private `digest` - and none of them fail `cargo check`, `clippy`
// or the test suite, because rustdoc lints only fire when rustdoc runs.
//
// Denied only where the target can exist. Fourteen kernel-visible doc comments name
// client-ring items - `SpendLedger`, `Caller`, `DelegateTool`, `Runner` - because that is
// what the reader of a kernel type needs to know about. Under `--no-default-features` those
// items are not compiled, so rustdoc cannot resolve a link to them however it is written,
// and the only alternatives are a `cfg_attr` pair on every one of those lines or deleting
// the cross-reference. docs.rs builds all features, which is the page a reader actually
// lands on.
//
// The rule for everything else: a reference to an item behind an OPTIONAL feature - `mcp`,
// `schema` - is written as a plain code span with the reason, never a link, because it
// dangles in the default build, which is a configuration a reader does plausibly document
// in. `Protocol::repair_prompt_for` set that precedent for `Runner`; `McpClient::with_scanner`
// and `TypedTool::derived` follow it. All three of `--all-features`, default and
// `--no-default-features` build the docs cleanly.
#![cfg_attr(feature = "client", deny(rustdoc::broken_intra_doc_links))]
#![deny(rustdoc::private_intra_doc_links)]
#![deny(rustdoc::redundant_explicit_links)]
#![forbid(unsafe_code)]
#![warn(clippy::missing_errors_doc, clippy::missing_panics_doc)]
#![cfg_attr(docsrs, feature(doc_auto_cfg))]

pub mod bounds;
pub mod content;
pub mod context;
pub mod message;
pub mod prompt;
pub mod protocol;
pub mod secret;
pub mod session;
pub mod step;
// OpenTelemetry GenAI span vocabulary. Kernel-side: the constants are just strings, so a
// sans-IO embedder can name its own spans consistently without pulling in the client ring.
pub mod telemetry;
pub mod template;

// Test-only HTTP scaffolding so the transports are exercised over a real socket.
#[cfg(all(test, feature = "client"))]
mod testing;

#[cfg(feature = "client")]
pub mod agentic_runner;
#[cfg(feature = "client")]
pub mod embedding;
#[cfg(feature = "client")]
pub mod eval;
#[cfg(feature = "client")]
pub mod extract;
#[cfg(feature = "client")]
pub mod graph;
// In the client ring, not the kernel: a `SpendLedger` is consulted by `Runner` and scopes on
// a `Caller`, both of which live here. Declared unconditionally when it landed, which broke
// `--no-default-features`, the kernel-only build the sans-IO promise is about.
#[cfg(feature = "client")]
pub mod ledger;
#[cfg(feature = "mcp")]
pub mod mcp;
#[cfg(feature = "client")]
pub mod memory;
#[cfg(feature = "client")]
pub mod provider;
#[cfg(feature = "client")]
pub mod record;
#[cfg(feature = "client")]
pub mod retriever;
#[cfg(feature = "client")]
pub mod runner;
#[cfg(feature = "client")]
pub mod tool;
#[cfg(all(test, feature = "tracing"))]
mod warning_capture;

/// The convenient single-import surface: `use polarstrike_agentic::prelude::*;`.
pub mod prelude {
    pub use crate::bounds::{Bounds, Pricing, PricingTable, StopReason};
    pub use crate::content::{
        COMMON_INJECTION_MARKERS, Fence, MarkerScanner, PROTOCOL_MIMICRY_MARKERS, Provenance,
        chunk_text, estimate_tokens,
    };
    pub use crate::context::{CompactionReport, ContextStrategy, EvidenceCompactor};
    pub use crate::message::{Attachment, Message, Role};
    pub use crate::prompt::{GroundingBuilder, SystemPromptBuilder};
    pub use crate::protocol::{
        Action, FinishSpec, JsonProtocol, Protocol, StreamProjector, TextAnswer, ToolCall,
    };
    pub use crate::secret::{SecretString, scrub};
    pub use crate::session::{
        AgenticSession, ModelReply, SessionCheckpoint, SessionConfig, SessionError, ToolOutcome,
        Turn,
    };
    pub use crate::step::{Attribution, StepKind, StepRecord, Usage};
    pub use crate::template::{PromptTemplate, TemplateError, TemplateValues};

    #[cfg(feature = "client")]
    pub use crate::agentic_runner::{
        AgenticBuilder, AgenticRunner, Assembly, GatedBuilderRun, RunnerParts,
    };
    #[cfg(feature = "client")]
    pub use crate::embedding::{Embedder, OpenAiCompatEmbeddings, cosine_similarity};
    #[cfg(feature = "client")]
    pub use crate::eval::{
        CaseReport, EvalCase, Evaluation, Gate, GateResult, check_gates, evaluate,
    };
    #[cfg(feature = "client")]
    pub use crate::extract::{ExtractError, ExtractReport, Extractor};
    #[cfg(feature = "client")]
    pub use crate::graph::{
        AgenticNode, Branch, END, EdgeShape, FallbackNode, FnNode, Graph, GraphBounds,
        GraphBuildError, GraphBuilder, GraphCheckpoint, GraphError, GraphEvent, GraphOutcome,
        GraphRecorder, GraphRecorderError, GraphRunner, GraphSession, GraphSessionError,
        GraphState, GraphStopReason, GraphTurn, InMemoryGraphRecorder, Node, NodeContext,
        NodeError, NodeOutcome, NodeRecord, NodeRecordKind, RetryNode, SubgraphNode,
    };
    #[cfg(feature = "client")]
    pub use crate::ledger::{LedgerVerdict, SpendLedger};
    #[cfg(feature = "mcp")]
    pub use crate::mcp::{
        HttpTransport, McpClient, McpError, McpTool, McpToolSpec, McpToolset, McpTransport,
    };
    #[cfg(feature = "client")]
    pub use crate::memory::{
        InMemoryMemory, MemoryError, MemoryRecord, MemoryStore, RecallTool, VectorMemory,
    };
    #[cfg(feature = "client")]
    pub use crate::provider::{
        ChatParams, ChatReply, PromptCache, Provider, ProviderError,
        anthropic::AnthropicNative,
        azure::AzureOpenAi,
        cache::{CachedProvider, InMemoryCache, ResponseCache},
        fallback::FallbackProvider,
        gemini::GeminiNative,
        known,
        openai::OpenAiCompat,
        rate_limit::RateLimitedProvider,
        retry::RetryProvider,
    };
    #[cfg(feature = "client")]
    pub use crate::record::{DiscardRecorder, InMemoryRecorder, Recorder, RecorderError};
    #[cfg(feature = "client")]
    pub use crate::retriever::{
        Document, MemoryRetriever, RetrievalFilter, RetrievalTool, Retriever, RetrieverError,
    };
    #[cfg(feature = "client")]
    pub use crate::runner::{
        GatedRun, RunContext, RunError, RunOutcome, Runner, RunnerEvent, ToolGate,
    };
    #[cfg(feature = "client")]
    pub use crate::tool::delegate::{DelegateTool, OutcomeSummarizer, SessionBuilder};
    #[cfg(feature = "client")]
    pub use crate::tool::typed::TypedTool;
    #[cfg(feature = "client")]
    pub use crate::tool::{
        Caller, Idempotency, IdempotencyStore, Invocation, Reservation, Safety, Tool, ToolContext,
        ToolDenial, ToolError, ToolRegistry, UsageSink,
    };
}

// The README is part of the tested surface: this carrier exists only while rustdoc
// collects doctests, so `cargo test` compiles every `rust` fence in the README without
// gluing its badges and install prose onto the docs.rs front page, the `//!` docs above
// stay the curated crate-level page, and a README sample that drifts from the API fails
// the build instead of failing the first reader who copies it. Gated on `client` because
// the README's front-door example uses the provider/runner surface, a kernel-only
// doctest pass must not be failed by examples of features it deliberately excludes.
#[cfg(all(doctest, feature = "client"))]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;
