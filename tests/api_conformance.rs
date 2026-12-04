//! The public-surface conformance net, asserted from outside the crate, so every rule
//! the compiler applies to a real consumer (visibility, `#[non_exhaustive]`, auto traits,
//! object safety) applies to these assertions too.
//!
//! No published release exists yet, so `cargo-semver-checks` has no baseline to diff
//! against. Until there is one, this file is the mechanical lock on the shipped surface: a change
//! that renames a public path, alters a locked signature, drops an auto trait or a
//! serde/`Clone` contract, breaks a trait's object safety, or leaks a contained
//! credential through `Debug` fails here, in-repo, instead of failing the first
//! downstream build.
//!
//! Deliberately **not** gated behind the `client` feature as a whole: the kernel half
//! must compile and run under `--no-default-features`, because kernel-only is an
//! advertised, first-class configuration (`cargo test --no-default-features` runs this file
//! in that shape).
//! Everything client-only lives in the `client_surface` module at the bottom, gated
//! there and *only* there. A file-level `#![cfg(feature = "client")]` would compile this
//! whole net to nothing in the kernel leg, locking none of the kernel surface it claims
//! to lock, and hiding the loss behind a green run over an empty test binary.

// A conformance net asserts EXACT public signatures via fn-pointer coercions; the whole point
// is spelling the full type, so the complexity lint is off for this file alone.
#![allow(clippy::type_complexity)] // the coercions in both halves, kernel and client

use std::sync::Arc;
use std::time::Duration;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::protocol::extract_json;
use polarstrike_agentic::secret::REDACTION;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

// Every session lock drives through the built-in spec, so this file does not depend on
// the `FinishSpec` trait's method signatures and survives their evolution.
type KernelProtocol = JsonProtocol<TextAnswer>;
type KernelSession = AgenticSession<KernelProtocol>;

fn assert_send_sync<T: Send + Sync>() {}
fn assert_serde<T: Serialize + DeserializeOwned>() {}
fn assert_clone<T: Clone>() {}

#[test]
fn kernel_types_stay_send_and_sync_and_context_strategies_stay_object_safe() {
    // Guards C-SEND-SYNC on the sans-IO kernel: an accidentally introduced `Rc`,
    // `RefCell`, or raw pointer in any of these types compiles fine in isolation and
    // only fails the consumer who first moves a session across a task boundary.
    assert_send_sync::<Bounds>();
    assert_send_sync::<Pricing>();
    assert_send_sync::<StopReason>();
    assert_send_sync::<Message>();
    assert_send_sync::<Role>();
    assert_send_sync::<Provenance>();
    assert_send_sync::<Fence>();
    assert_send_sync::<MarkerScanner>();
    assert_send_sync::<CompactionReport>();
    assert_send_sync::<EvidenceCompactor>();
    assert_send_sync::<ToolCall>();
    assert_send_sync::<Action<String>>();
    assert_send_sync::<TextAnswer>();
    assert_send_sync::<KernelProtocol>();
    assert_send_sync::<SecretString>();
    assert_send_sync::<ModelReply<'static>>();
    assert_send_sync::<SessionCheckpoint>();
    assert_send_sync::<SessionConfig<KernelProtocol>>();
    assert_send_sync::<SessionError>();
    assert_send_sync::<Turn<String>>();
    assert_send_sync::<KernelSession>();
    assert_send_sync::<Attribution>();
    assert_send_sync::<StepKind>();
    assert_send_sync::<StepRecord>();
    assert_send_sync::<Usage>();
    assert_send_sync::<SystemPromptBuilder>();
    assert_send_sync::<GroundingBuilder>();
    assert_send_sync::<PromptTemplate>();
    assert_send_sync::<TemplateValues>();
    assert_send_sync::<TemplateError>();

    // `compact_with` takes `&dyn ContextStrategy`: the trait must stay usable as a
    // shared, thread-safe object. A default method with generics would end that quietly.
    assert_send_sync::<Arc<dyn ContextStrategy>>();
}

#[test]
fn kernel_durable_formats_keep_their_serde_and_clone_contracts() {
    // Checkpoints, step records and bounds are persisted and replayed by consumers. A
    // field type without a serde impl slips into one of these, the derive silently
    // stops compiling downstream, and every stored run becomes unreadable.
    assert_serde::<Bounds>();
    assert_serde::<Pricing>();
    assert_serde::<StopReason>();
    assert_serde::<Message>();
    assert_serde::<Role>();
    assert_serde::<Provenance>();
    assert_serde::<Fence>();
    assert_serde::<ToolCall>();
    assert_serde::<Attribution>();
    assert_serde::<StepKind>();
    assert_serde::<StepRecord>();
    assert_serde::<Usage>();
    assert_serde::<SessionCheckpoint>();

    assert_clone::<Bounds>();
    assert_clone::<Pricing>();
    assert_clone::<Message>();
    assert_clone::<Fence>();
    assert_clone::<MarkerScanner>();
    assert_clone::<EvidenceCompactor>();
    assert_clone::<TextAnswer>();
    assert_clone::<KernelProtocol>();
    assert_clone::<SecretString>();
    assert_clone::<ModelReply<'static>>();
    assert_clone::<SessionCheckpoint>();
    assert_clone::<ToolCall>();
    assert_clone::<Attribution>();
    assert_clone::<StepRecord>();
    assert_clone::<Usage>();
    assert_clone::<PromptTemplate>();
    assert_clone::<TemplateValues>();
}

#[test]
fn kernel_public_signatures_hold_under_fn_pointer_coercion() {
    // Each binding compiles only while the named path keeps this exact arity and these
    // exact parameter and return types, the same inference a caller relies on, so an
    // incompatible change fails here rather than as a downstream build break. Generic
    // parameters are pinned through the expected type.

    // Budgets.
    let _: fn(u64, u64) -> Pricing = Pricing::per_1k;
    let _: fn(u64, u64) -> Pricing = Pricing::per_million;
    let _: fn(&Pricing, u64, u64) -> u64 = Pricing::cost_micros;
    let _: fn(&Pricing) -> bool = Pricing::is_free;
    let _: fn(Bounds, u32) -> Bounds = Bounds::with_max_model_rounds;
    let _: fn(Bounds, u32) -> Bounds = Bounds::with_max_tool_invocations;
    let _: fn(Bounds, u32) -> Bounds = Bounds::with_max_repairs;
    let _: fn(Bounds, Duration) -> Bounds = Bounds::with_wall_clock;
    let _: fn(Bounds, u32) -> Bounds = Bounds::with_max_steps;
    let _: fn(Bounds, usize) -> Bounds = Bounds::with_tool_result_cap_bytes;
    let _: fn(Bounds, usize) -> Bounds = Bounds::with_max_reply_bytes;
    let _: fn(Bounds, u64) -> Bounds = Bounds::with_max_total_tokens;
    let _: fn(Bounds, u64) -> Bounds = Bounds::with_max_cost_micros;
    let _: fn(Bounds, Pricing) -> Bounds = Bounds::with_pricing;
    let _: fn(&StopReason) -> bool = StopReason::is_budget;

    // Transcript.
    let _: fn(String) -> Message = Message::system;
    let _: fn(String) -> Message = Message::user;
    let _: fn(String) -> Message = Message::assistant;

    // The protocol and its leniency switches.
    let _: fn(TextAnswer) -> KernelProtocol = JsonProtocol::new;
    let _: fn() -> TextAnswer = TextAnswer::new;
    let _: fn(String) -> TextAnswer = TextAnswer::field;
    let _: fn(KernelProtocol, Vec<String>) -> KernelProtocol = JsonProtocol::with_tool_names;
    let _: fn(KernelProtocol, String, String) -> KernelProtocol = JsonProtocol::with_verbs;
    let _: fn(KernelProtocol) -> KernelProtocol = JsonProtocol::without_batch_hint;
    let _: fn(&KernelProtocol) -> Vec<&str> = JsonProtocol::tool_names;
    let _: fn(&str) -> Option<Value> = extract_json;

    // The session's driver seam, the relay protocol itself.
    let _: fn(&'static str, u64, u64) -> ModelReply<'static> = ModelReply::new;
    let _: fn(ModelReply<'static>, Attribution) -> ModelReply<'static> =
        ModelReply::with_attribution;
    let _: fn(ModelReply<'static>) -> ModelReply<'static> = ModelReply::served_from_cache;
    let _: fn(String, String) -> Attribution = Attribution::new;
    let _: fn(KernelProtocol) -> SessionConfig<KernelProtocol> = SessionConfig::new;
    let _: fn(SessionConfig<KernelProtocol>, Bounds) -> SessionConfig<KernelProtocol> =
        SessionConfig::with_bounds;
    let _: fn(SessionConfig<KernelProtocol>, MarkerScanner) -> SessionConfig<KernelProtocol> =
        SessionConfig::with_output_scanner;
    let _: fn(SessionConfig<KernelProtocol>, String) -> SessionConfig<KernelProtocol> =
        SessionConfig::with_prompt_version;
    let _: fn(SessionConfig<KernelProtocol>, Vec<Message>) -> KernelSession = AgenticSession::new;
    let _: fn(&mut KernelSession) -> Turn<String> = AgenticSession::start;
    let _: fn(&mut KernelSession, ModelReply<'static>) -> Result<Turn<String>, SessionError> =
        AgenticSession::feed_model_reply;
    let _: fn(&mut KernelSession, Value, Option<Duration>) -> Result<Turn<String>, SessionError> =
        AgenticSession::feed_tool_result;
    let _: fn(&mut KernelSession, StopReason) -> Turn<String> = AgenticSession::stop_now;
    let _: fn(&mut KernelSession, Duration) = AgenticSession::record_model_latency;
    let _: fn(&KernelSession) -> SessionCheckpoint = AgenticSession::checkpoint;
    let _: fn(SessionConfig<KernelProtocol>, SessionCheckpoint) -> KernelSession =
        AgenticSession::resume;
    let _: fn(&KernelSession) -> Usage = AgenticSession::usage;
    let _: fn(&KernelSession) -> &[Message] = AgenticSession::messages;
    let _: fn(&KernelSession) -> &[Attribution] = AgenticSession::attributions;
    let _: fn(&KernelSession) -> Duration = AgenticSession::remaining_wall_clock;
    let _: fn(&mut KernelSession) -> Vec<StepRecord> = AgenticSession::drain_steps;

    // The audit record's growth-safe entry point (fixtures and replay harnesses build on
    // it precisely so a new field is not a source break for them).
    let _: fn(u32, StepKind, String) -> StepRecord = StepRecord::new;

    // Containment.
    let _: fn(String) -> SecretString = SecretString::new;
    let _: fn(&SecretString) -> &str = SecretString::expose;
    let _: fn(&SecretString) -> bool = SecretString::is_empty;
    let _: fn(&str) -> String = scrub;

    // Prompt assembly.
    let _: fn() -> SystemPromptBuilder = SystemPromptBuilder::new;
    let _: fn(SystemPromptBuilder, String) -> SystemPromptBuilder = SystemPromptBuilder::contract;
    let _: fn(SystemPromptBuilder, String) -> SystemPromptBuilder = SystemPromptBuilder::operator;
    let _: fn(SystemPromptBuilder) -> String = SystemPromptBuilder::build;
    let _: fn(String) -> GroundingBuilder = GroundingBuilder::new;
    let _: fn(GroundingBuilder, Fence) -> GroundingBuilder = GroundingBuilder::with_fence;
    let _: fn(GroundingBuilder, String, String) -> GroundingBuilder = GroundingBuilder::trusted;
    let _: fn(GroundingBuilder, String, String) -> GroundingBuilder = GroundingBuilder::evidence;
    let _: fn(GroundingBuilder) -> String = GroundingBuilder::build;
    let _: fn(&Fence, &str) -> String = Fence::wrap;
    let _: fn() -> MarkerScanner = MarkerScanner::recommended;
    let _: fn(String) -> Result<PromptTemplate, TemplateError> = PromptTemplate::parse;
    let _: fn(&PromptTemplate, &TemplateValues) -> Result<String, TemplateError> =
        PromptTemplate::render;
    let _: fn(&PromptTemplate) -> &[String] = PromptTemplate::variables;
    let _: fn() -> TemplateValues = TemplateValues::new;
    let _: fn(TemplateValues, Fence) -> TemplateValues = TemplateValues::with_fence;
    let _: fn(TemplateValues, String, String) -> TemplateValues = TemplateValues::evidence;
}

#[test]
fn the_secret_debug_marker_and_the_scrub_redaction_are_stable_public_output() {
    // Consumers' log scrubbers and alert rules match on these exact renderings, a
    // reworded marker would silently un-hook every one of them, so the strings are
    // locked as public surface, not implementation detail.
    assert_eq!(REDACTION, "[REDACTED]");
    let canary = SecretString::new("sk-live-conformance-net-0123456789abc");
    assert_eq!(format!("{canary:?}"), "SecretString([REDACTED])");

    let scrubbed = scrub("authorization: Bearer conformance0123456789TOKENtoken00");
    assert!(
        !scrubbed.contains("conformance0123456789TOKENtoken00"),
        "a bearer credential survived scrubbing: {scrubbed}"
    );
    assert!(
        scrubbed.contains(REDACTION),
        "no marker substituted: {scrubbed}"
    );
}

#[test]
fn kernel_debug_renderings_name_their_type() {
    // C-DEBUG / C-DEBUG-NONEMPTY on the kernel: an empty or anonymous Debug turns an
    // operator's session dump into noise exactly when it is needed.
    let session = KernelSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        vec![Message::system("contract")],
    );
    for (name, rendered) in [
        ("AgenticSession", format!("{session:?}")),
        ("Bounds", format!("{:?}", Bounds::default())),
    ] {
        assert!(
            rendered.contains(name),
            "Debug for {name} should name the type: {rendered}"
        );
    }
}

#[cfg(feature = "client")]
mod client_surface {
    use std::sync::Arc;
    use std::time::Duration;

    use polarstrike_agentic::prelude::*;
    use polarstrike_agentic::provider::is_retryable_status;
    use polarstrike_agentic::tool::ToolDenial;
    use serde_json::Value;

    use super::{assert_clone, assert_send_sync, assert_serde};

    // The smallest legal graph state, enough to pin the graph layer's generic surface.
    #[derive(Clone)]
    struct Flow;
    impl GraphState for Flow {
        type Update = ();
        fn apply(&mut self, _update: ()) {}
    }

    /// The surface added while closing this release's budget, idempotency and audit gaps.
    ///
    /// A conformance net only locks what it names, so a net that is not extended alongside
    /// the API it guards covers steadily less while continuing to pass, the same shape as a
    /// check that observes nothing. Every item below was reachable only because it was
    /// checked by hand; this is that check made permanent.
    #[test]
    fn the_spend_ledger_idempotency_store_and_usage_surface_are_locked() {
        use polarstrike_agentic::ledger::{LedgerVerdict, SpendLedger};
        use polarstrike_agentic::session::ToolOutcome;
        use polarstrike_agentic::tool::{IdempotencyStore, Reservation, UsageSink};

        // Auto traits: all of these cross task boundaries, a ledger and a store are shared
        // behind `&`/`Arc` across concurrent runs, and a sink is read after a `join_all`.
        assert_send_sync::<LedgerVerdict>();
        assert_send_sync::<Reservation>();
        assert_send_sync::<UsageSink>();
        assert_send_sync::<ToolOutcome>();
        assert_send_sync::<Box<dyn SpendLedger>>();
        assert_send_sync::<Box<dyn IdempotencyStore>>();

        // Object safety, which is the whole point of both traits: a consumer supplies an
        // implementation and hands it over as `&dyn` / `Arc<dyn>`.
        let _: Option<&dyn SpendLedger> = None;
        let _: Option<Arc<dyn IdempotencyStore>> = None;

        // `Clone` on the value types a driver moves around.
        assert_clone::<LedgerVerdict>();
        assert_clone::<Reservation>();
        assert_clone::<ToolOutcome>();

        // Locked signatures. A rename or an argument change fails here rather than in the
        // first downstream build.
        let _: fn(&Usage, &Usage) -> Usage = |a, b| a.since(b);
        let _: fn(&mut Usage, &Usage) = Usage::merge_spend;
        let _: fn(&Bounds) -> bool = Bounds::cost_ceiling_is_enforceable;
        let _: fn(&GraphBounds) -> bool = GraphBounds::cost_ceiling_is_enforceable;
        let _: fn(&ToolRegistry) -> usize = ToolRegistry::tracked_runs;
        let _: fn(&ToolRegistry) -> usize = ToolRegistry::tracked_run_cap;
        let _: fn(&ToolRegistry, &str) = ToolRegistry::forget_run;
        let _: fn(Value) -> ToolOutcome = ToolOutcome::new;
        let _: fn(ToolOutcome, Usage) -> ToolOutcome = ToolOutcome::with_usage;
        let _: fn(ToolOutcome, Duration) -> ToolOutcome = ToolOutcome::with_duration;
        let _: fn(&UsageSink) -> Usage = UsageSink::total;
        let _: fn(String) -> LedgerVerdict = LedgerVerdict::deny;
        let _: fn(&LedgerVerdict) -> bool = LedgerVerdict::is_allowed;

        // `Usage::ZERO` is a const, so it is usable where `Default` is not.
        const _: Usage = Usage::ZERO;
    }

    #[test]
    fn client_types_that_cross_task_boundaries_stay_send_and_sync() {
        // The IO ring is driven from async tasks; losing an auto trait here strands
        // every consumer that spawns a run.
        assert_send_sync::<ChatParams>();
        assert_send_sync::<ChatReply>();
        assert_send_sync::<ProviderError>();
        assert_send_sync::<OpenAiCompat>();
        assert_send_sync::<AnthropicNative>();
        assert_send_sync::<GeminiNative>();
        assert_send_sync::<AzureOpenAi>();
        assert_send_sync::<FallbackProvider>();
        assert_send_sync::<RetryProvider<OpenAiCompat>>();
        assert_send_sync::<RateLimitedProvider<OpenAiCompat>>();
        assert_send_sync::<CachedProvider<OpenAiCompat>>();
        assert_send_sync::<InMemoryCache>();
        assert_send_sync::<OpenAiCompatEmbeddings>();
        assert_send_sync::<ToolRegistry>();
        assert_send_sync::<ToolError>();
        assert_send_sync::<ToolDenial>();
        assert_send_sync::<Safety>();
        assert_send_sync::<Idempotency>();
        assert_send_sync::<Caller>();
        assert_send_sync::<Invocation>();
        assert_send_sync::<InMemoryRecorder>();
        assert_send_sync::<DiscardRecorder>();
        assert_send_sync::<RecorderError>();
        assert_send_sync::<InMemoryMemory>();
        assert_send_sync::<VectorMemory<OpenAiCompatEmbeddings>>();
        assert_send_sync::<RecallTool>();
        assert_send_sync::<MemoryRecord>();
        assert_send_sync::<MemoryError>();
        assert_send_sync::<Document>();
        assert_send_sync::<MemoryRetriever>();
        assert_send_sync::<RetrievalTool<MemoryRetriever>>();
        assert_send_sync::<RetrieverError>();
        assert_send_sync::<RunContext<'static>>();
        assert_send_sync::<RunOutcome<String>>();
        assert_send_sync::<RunError>();
        assert_send_sync::<RunnerEvent>();
        assert_send_sync::<GraphBounds>();
        assert_send_sync::<GraphStopReason>();
        assert_send_sync::<NodeRecord>();
        assert_send_sync::<NodeRecordKind>();
        assert_send_sync::<InMemoryGraphRecorder>();
        assert_send_sync::<GraphRecorderError>();
    }

    #[test]
    fn public_traits_stay_usable_as_shared_thread_safe_objects() {
        // Each of these traits appears as `dyn` in a public signature (registry storage,
        // `FallbackProvider::new`, `RunContext::new`, `add_node`, `RecallTool::new`,
        // `CachedProvider::new`, `GraphRunner::with_recorder`). A generic method or a
        // dropped supertrait ends object safety, and with it every one of those call
        // sites, so both properties are pinned in one assertion per trait.
        assert_send_sync::<Arc<dyn Provider>>();
        assert_send_sync::<Arc<dyn Tool>>();
        assert_send_sync::<Arc<dyn Recorder>>();
        assert_send_sync::<Arc<dyn MemoryStore>>();
        assert_send_sync::<Arc<dyn Retriever>>();
        assert_send_sync::<Arc<dyn Embedder>>();
        assert_send_sync::<Arc<dyn ResponseCache>>();
        assert_send_sync::<Arc<dyn GraphRecorder>>();
        assert_send_sync::<Arc<dyn Node<Flow>>>();
    }

    #[test]
    fn client_durable_formats_keep_their_serde_and_clone_contracts() {
        // Graph audit records and bounds are persisted by graph recorders; replies and
        // params are cloned across retries and fallbacks.
        assert_serde::<GraphBounds>();
        assert_serde::<GraphStopReason>();
        assert_serde::<NodeRecord>();
        assert_serde::<NodeRecordKind>();
        assert_serde::<MemoryRecord>();
        assert_serde::<Document>();

        assert_clone::<ChatParams>();
        assert_clone::<ChatReply>();
        assert_clone::<Caller>();
        assert_clone::<GraphBounds>();
        assert_clone::<NodeRecord>();
        assert_clone::<MemoryRecord>();
        assert_clone::<Document>();
    }

    #[test]
    fn client_public_signatures_hold_under_fn_pointer_coercion() {
        // The same lock as the kernel test, for the IO ring. The adapter constructor
        // arities are locked deliberately: the docs have already drifted from one of
        // them once, and an arity change is the classic silent break for copied setup
        // code.
        let _: fn(String, String) -> AnthropicNative = AnthropicNative::new;
        let _: fn(String, Option<String>) -> OpenAiCompat = OpenAiCompat::new;
        let _: fn(String) -> GeminiNative = GeminiNative::new;
        let _: fn(String, String) -> GeminiNative = GeminiNative::with_base_url;
        let _: fn(String, String, String) -> AzureOpenAi = AzureOpenAi::new;
        let _: fn(String, Option<String>, String) -> OpenAiCompatEmbeddings =
            OpenAiCompatEmbeddings::new;
        let _: fn(Vec<Arc<dyn Provider>>) -> FallbackProvider = FallbackProvider::new;
        let _: fn(OpenAiCompat) -> RetryProvider<OpenAiCompat> = RetryProvider::new;
        let _: fn(RetryProvider<OpenAiCompat>, u32) -> RetryProvider<OpenAiCompat> =
            RetryProvider::with_max_retries;
        let _: fn(OpenAiCompat, Duration) -> RateLimitedProvider<OpenAiCompat> =
            RateLimitedProvider::new;
        let _: fn(OpenAiCompat, Arc<dyn ResponseCache>) -> CachedProvider<OpenAiCompat> =
            CachedProvider::new;
        let _: fn(usize) -> InMemoryCache = InMemoryCache::new;
        let _: fn() -> OpenAiCompat = known::ollama;
        let _: fn(String) -> OpenAiCompat = known::openai;
        let _: fn(String) -> ChatParams = ChatParams::new;
        let _: fn(ChatParams, f64) -> ChatParams = ChatParams::with_temperature;
        let _: fn(ChatParams, u64) -> ChatParams = ChatParams::with_max_tokens;
        let _: fn(String) -> ChatReply = ChatReply::new;
        let _: fn(ChatReply, u64, u64) -> ChatReply = ChatReply::with_usage;
        let _: fn(ChatReply, String, String) -> ChatReply = ChatReply::served_by;
        let _: fn(ChatReply) -> ChatReply = ChatReply::from_cache;
        let _: fn(&ChatReply) -> Attribution = ChatReply::attribution;
        let _: fn(&ProviderError) -> bool = ProviderError::is_retryable;
        let _: fn(&ProviderError) -> Option<Duration> = ProviderError::retry_after;
        let _: fn(u16) -> bool = is_retryable_status;

        // Authority, the allow-list, and the typed denial surface.
        let _: fn(String) -> Caller = Caller::new;
        let _: fn(Caller, String) -> Caller = Caller::with_realm;
        let _: fn(Caller, String) -> Caller = Caller::with_principal;
        let _: fn(Caller, Vec<String>) -> Caller = Caller::with_permissions;
        let _: fn() -> ToolRegistry = ToolRegistry::new;
        let _: fn(ToolRegistry) -> ToolRegistry = ToolRegistry::allow_effectful;
        let _: fn(ToolRegistry, usize) -> ToolRegistry = ToolRegistry::with_idempotency_ledger_cap;
        let _: fn(ToolRegistry, usize) -> ToolRegistry = ToolRegistry::with_tracked_run_cap;
        let _: fn(&ToolRegistry, &str) = ToolRegistry::forget_run;
        let _: fn(&ToolRegistry) -> Vec<&str> = ToolRegistry::names;
        let _: fn(&ToolRegistry) -> Vec<&str> = ToolRegistry::dispatchable_names;
        let _: fn(&ToolRegistry) -> String = ToolRegistry::catalog;
        let _: fn(&ToolRegistry) -> Vec<Value> = ToolRegistry::native_specs;
        let _: fn(String) -> ToolError = ToolError::msg;
        let _: fn(String) -> ToolError = ToolError::invalid_input;
        let _: fn(ToolError) -> ToolError = ToolError::retryable;
        let _: fn(&ToolError) -> &ToolDenial = ToolError::kind;
        let _: fn(&ToolError) -> bool = ToolError::is_retryable;

        // The drivers.
        let _: fn(&'static Caller, &'static dyn Recorder) -> RunContext<'static> = RunContext::new;
        let _: fn(
            &'static dyn Provider,
            &'static ToolRegistry,
            ChatParams,
            RunContext<'static>,
        ) -> Runner<'static> = Runner::new;
        let _: fn(
            &'static dyn Provider,
            ChatParams,
            RunContext<'static>,
        ) -> AgenticBuilder<'static, TextAnswer> = AgenticBuilder::text;

        // The graph ring.
        let _: fn() -> GraphBuilder<Flow> = Graph::<Flow>::builder;
        let _: fn(&'static Graph<Flow>, GraphBounds, Flow) -> GraphSession<'static, Flow> =
            GraphSession::new;
    }

    #[test]
    fn decorator_debug_renderings_never_carry_the_contained_credential() {
        // security_invariants locks the bare adapters' Debug; these are the hand-written
        // Debug impls on the decorators and the driver, which render an inner adapter. A
        // decorator that reached past the inner value's (redacting) Debug into its raw
        // fields would move a key from containment into every log line that prints the
        // provider stack.
        const MARKER: &str = "sk-live-DECORATOR-MARKER-0123456789abcd";
        let rendered = [
            format!("{:?}", RetryProvider::new(known::openai(MARKER))),
            format!(
                "{:?}",
                RateLimitedProvider::new(known::openai(MARKER), Duration::from_millis(1))
            ),
            format!(
                "{:?}",
                CachedProvider::new(known::openai(MARKER), Arc::new(InMemoryCache::new(4)))
            ),
            format!(
                "{:?}",
                FallbackProvider::new(vec![Arc::new(known::openai(MARKER))])
            ),
        ];
        for text in &rendered {
            assert!(
                !text.contains(MARKER) && !text.contains("sk-live"),
                "a decorator rendered its inner adapter's credential: {text}"
            );
        }

        let provider = known::openai(MARKER);
        let registry = ToolRegistry::new();
        let caller = Caller::new("conformance");
        let recorder = InMemoryRecorder::new();
        let runner = Runner::new(
            &provider,
            &registry,
            ChatParams::new("m"),
            RunContext::new(&caller, &recorder),
        );
        let text = format!("{runner:?}");
        assert!(
            !text.contains(MARKER),
            "the runner's Debug rendered its provider's credential: {text}"
        );
    }

    #[test]
    fn client_debug_renderings_name_their_type() {
        // C-DEBUG-NONEMPTY on the IO ring: an anonymous Debug turns a provider-stack
        // dump into noise exactly when an operator is diagnosing a failing run.
        for (name, rendered) in [
            ("ToolRegistry", format!("{:?}", ToolRegistry::new())),
            ("InMemoryRecorder", format!("{:?}", InMemoryRecorder::new())),
            (
                "FallbackProvider",
                format!(
                    "{:?}",
                    FallbackProvider::new(vec![Arc::new(known::ollama())])
                ),
            ),
            (
                "RetryProvider",
                format!("{:?}", RetryProvider::new(known::ollama())),
            ),
        ] {
            assert!(
                rendered.contains(name),
                "Debug for {name} should name the type: {rendered}"
            );
        }
    }
}
