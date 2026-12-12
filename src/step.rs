//! What the record of a run contains: the steps, who answered, and what was used.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The model that answered, and the provider it came from.
///
/// Both are what the provider reported. They can differ from what you asked for, for example
/// when a fallback took over.
///
/// ```
/// use polarstrike_agentic::step::Attribution;
///
/// let served = Attribution::new("llama3.2", "ollama");
/// assert_eq!(served.to_string(), "ollama/llama3.2");
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribution {
    /// The name of the model.
    pub model: String,
    /// The name of the provider.
    pub provider: String,
}

impl Attribution {
    /// Creates one from a model and a provider.
    pub fn new(model: impl Into<String>, provider: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            provider: provider.into(),
        }
    }
}

impl std::fmt::Display for Attribution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

/// What a step is about. New kinds can be added, so end a `match` with `_`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StepKind {
    /// A tool ran, or was refused.
    Invoke,
    /// The model concluded.
    Finish,
    /// Something worth knowing, such as a limit that was reached, another model that took over,
    /// or a suspicious phrase.
    ///
    /// Requests to repair a reply are not in the record.
    Note,
}

/// One step in the record of a run.
///
/// Use [`run_id`](Self::run_id), [`scope`](Self::scope) and [`seq`](Self::seq) together to
/// identify a step, because [`seq`](Self::seq) starts at 1 in every session. New fields can be
/// added. They are optional, so stored steps stay readable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    /// The number of the step, starting at 1.
    pub seq: u32,
    /// What the step is about.
    pub kind: StepKind,
    /// The tool, if it is about one.
    pub tool: Option<String>,
    /// A short title, such as `Tool: order_status`.
    pub title: String,
    /// What the tool received.
    pub input: Option<Value>,
    /// What came back, shortened to the size you allowed.
    pub evidence: Option<Value>,
    /// A sentence about the step.
    pub note: Option<String>,
    /// Who the step comes from: `model`, `model+tool`, `framework`, or `driver` for a note of
    /// your own code.
    pub source: String,
    /// How long it took.
    pub duration: Option<Duration>,
    /// The model that answered last. It is empty before the first reply.
    #[serde(default)]
    pub attribution: Option<Attribution>,
    /// The version of your prompt.
    #[serde(default)]
    pub prompt_version: Option<String>,
    /// The id of the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The customer or workspace of the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realm: Option<String>,
    /// The person or service the run acted for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    /// When the step was stored, in milliseconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at_ms: Option<u64>,
    /// The name of the specialist that wrote the step. It is empty for the run itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// Wall-clock milliseconds since the Unix epoch, or `None` if the host clock is set before
/// 1970.
///
/// `None` rather than a panic or a zero: a clock this wrong is the host's problem, and an
/// audit record with an honestly absent timestamp is better than one asserting the run
/// happened at the epoch.
///
/// Lives beside the records rather than in one driver because BOTH drivers stamp: `Runner`
/// for [`StepRecord`] and `GraphRunner` for
/// `NodeRecord`. It was private to the session runner while the
/// graph's trail carried no timestamp at all.
///
/// `#[cfg(feature = "client")]` because both callers are drivers, and both drivers live in
/// the client ring. That is not an accident of layering: the kernel is defined not to have a
/// clock, it is why [`StepRecord::stamped`] takes a timestamp rather than reading one, so
/// a kernel-only build has nothing to call this and compiling it there is dead weight.
#[cfg(feature = "client")]
pub(crate) fn unix_millis() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
}

impl StepRecord {
    /// Adds who the run acted for and when. `Runner` does this. Do it yourself if you drive a
    /// session by hand.
    #[must_use]
    pub fn stamped(
        mut self,
        run_id: Option<&str>,
        realm: Option<&str>,
        principal: Option<&str>,
        recorded_at_ms: Option<u64>,
    ) -> Self {
        self.run_id = run_id.map(str::to_string);
        self.realm = realm.map(str::to_string);
        self.principal = principal.map(str::to_string);
        self.recorded_at_ms = recorded_at_ms;
        self
    }

    /// Mark which delegated child loop wrote this step. Framework-managed: a
    /// `DelegateTool` sets it on the run it drives.
    ///
    /// Gated on `client` because the only thing that stamps a step is the runner, as it persists
    /// each transition, and the runner is gated the same way. Without the gate this is dead code in
    /// a `--no-default-features` build, which the crate's own clippy gate treats as an error, and
    /// rightly: a `pub(crate)` method nothing can call is either a mistake or a leftover.
    #[cfg(feature = "client")]
    pub(crate) fn within(mut self, scope: Option<&str>) -> Self {
        self.scope = scope.map(str::to_string);
        self
    }

    /// Creates a step, for example for a test. Everything else is empty.
    #[must_use]
    pub fn new(seq: u32, kind: StepKind, title: impl Into<String>) -> Self {
        Self {
            seq,
            kind,
            tool: None,
            title: title.into(),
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
        }
    }

    /// Adds the name of the tool.
    #[must_use]
    pub fn with_tool(mut self, tool: impl Into<String>) -> Self {
        self.tool = Some(tool.into());
        self
    }

    /// Adds what the tool received.
    #[must_use]
    pub fn with_input(mut self, input: Value) -> Self {
        self.input = Some(input);
        self
    }

    /// Adds what came back.
    #[must_use]
    pub fn with_evidence(mut self, evidence: Value) -> Self {
        self.evidence = Some(evidence);
        self
    }

    /// Adds a sentence about the step.
    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// Adds who the step comes from.
    #[must_use]
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    /// Adds how long it took.
    #[must_use]
    pub fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = Some(duration);
        self
    }

    /// Adds the model that answered.
    #[must_use]
    pub fn with_attribution(mut self, attribution: Attribution) -> Self {
        self.attribution = Some(attribution);
        self
    }

    /// Adds the version of the prompt.
    #[must_use]
    pub fn with_prompt_version(mut self, version: impl Into<String>) -> Self {
        self.prompt_version = Some(version.into());
        self
    }
}

/// What a run used: tokens, calls, time and cost.
///
/// ```
/// use polarstrike_agentic::step::Usage;
///
/// let usage = Usage {
///     prompt_tokens: 1_200,
///     completion_tokens: 300,
///     ..Usage::ZERO
/// };
/// assert_eq!(usage.total_tokens(), 1_500);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// The tokens sent.
    pub prompt_tokens: u64,
    /// The tokens received.
    pub completion_tokens: u64,
    /// How many times the model was called.
    pub model_rounds: u32,
    /// How many tool calls there were.
    pub tool_invocations: u32,
    /// How long the model worked, in milliseconds.
    #[serde(default)]
    pub model_time_ms: u64,
    /// How long the first call of the model took, in milliseconds.
    #[serde(default)]
    pub first_response_ms: u64,
    /// How long the tools worked, in milliseconds. If several ran at the same time, their times
    /// are added.
    #[serde(default)]
    pub tool_time_ms: u64,
    /// The cost in millionths of your currency. It is 0 if you set no prices.
    #[serde(default)]
    pub cost_micros: u64,
    /// Tokens of replies that came from your own cache. Nothing was paid for them, so they are
    /// not in any other number here.
    #[serde(default)]
    pub cached_tokens: u64,
    /// Sent tokens that the provider read from its cache. They cost something and count against
    /// the limits.
    #[serde(default)]
    pub cache_read_tokens: u64,
    /// Sent tokens that the provider stored in its cache. They cost something and count against
    /// the limits.
    #[serde(default)]
    pub cache_write_tokens: u64,
}

impl Usage {
    /// Nothing used, as a constant.
    pub const ZERO: Self = Self {
        prompt_tokens: 0,
        completion_tokens: 0,
        model_rounds: 0,
        tool_invocations: 0,
        model_time_ms: 0,
        first_response_ms: 0,
        tool_time_ms: 0,
        cost_micros: 0,
        cached_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    };

    /// Adds the tokens, the time and the cost of another run.
    ///
    /// The numbers of model and tool calls are not added, because their limits apply to each run
    /// alone.
    pub const fn merge_spend(&mut self, other: &Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(other.completion_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
        self.cost_micros = self.cost_micros.saturating_add(other.cost_micros);
        self.model_time_ms = self.model_time_ms.saturating_add(other.model_time_ms);
        self.tool_time_ms = self.tool_time_ms.saturating_add(other.tool_time_ms);
    }

    /// Returns the difference to an earlier value. A result below zero becomes zero.
    #[must_use]
    pub const fn since(&self, earlier: &Self) -> Self {
        Self {
            prompt_tokens: self.prompt_tokens.saturating_sub(earlier.prompt_tokens),
            completion_tokens: self
                .completion_tokens
                .saturating_sub(earlier.completion_tokens),
            model_rounds: self.model_rounds.saturating_sub(earlier.model_rounds),
            tool_invocations: self
                .tool_invocations
                .saturating_sub(earlier.tool_invocations),
            model_time_ms: self.model_time_ms.saturating_sub(earlier.model_time_ms),
            first_response_ms: self.first_response_ms,
            tool_time_ms: self.tool_time_ms.saturating_sub(earlier.tool_time_ms),
            cost_micros: self.cost_micros.saturating_sub(earlier.cost_micros),
            cached_tokens: self.cached_tokens.saturating_sub(earlier.cached_tokens),
            cache_read_tokens: self
                .cache_read_tokens
                .saturating_sub(earlier.cache_read_tokens),
            cache_write_tokens: self
                .cache_write_tokens
                .saturating_sub(earlier.cache_write_tokens),
        }
    }

    /// Returns all tokens that were paid for. The limit on tokens uses this number.
    #[must_use]
    pub const fn total_tokens(&self) -> u64 {
        self.prompt_tokens
            .saturating_add(self.completion_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }

    /// Returns all tokens, including those from your own cache.
    #[must_use]
    pub const fn observed_tokens(&self) -> u64 {
        self.total_tokens().saturating_add(self.cached_tokens)
    }

    /// Returns how much of the sent text the provider read from its cache, in percent.
    ///
    /// If it stays near 0 in a long run, the beginning of your prompt changes with every call,
    /// and you pay for storing it without a benefit.
    #[must_use]
    pub const fn cache_hit_percent(&self) -> u64 {
        // In `u128`, and not because the inputs are large. Saturating `u64` arithmetic is the
        // right answer for a COUNT and the wrong one for a RATIO: `read * 100` saturates once
        // `read` passes about 1.8e17, and a saturated numerator over an unsaturated
        // denominator reports a fully-cached run as 1%. Counts come off a restored
        // checkpoint, which is whatever a file says, and this module already treats that as
        // hostile input in three other places.
        //
        // Neither operation can overflow `u128`: the widest is `u64::MAX * 100`, and the
        // quotient is at most 100, so the cast back is exact.
        let served = self.prompt_tokens as u128 + self.cache_read_tokens as u128;
        if served == 0 {
            return 0;
        }
        (self.cache_read_tokens as u128 * 100 / served) as u64
    }
}

#[cfg(test)]
mod tests {
    /// The cache figure an operator tunes breakpoints against, and it had no test at all,
    /// a public accessor with real arithmetic in it: a saturating add, a zero guard, and an
    /// integer division that truncates.
    #[test]
    fn the_cache_hit_percentage_divides_by_what_was_served_not_by_what_was_billed() {
        let usage = |prompt: u64, read: u64| Usage {
            prompt_tokens: prompt,
            cache_read_tokens: read,
            ..Usage::default()
        };

        // No prompt traffic at all: 0, not a division by zero.
        assert_eq!(Usage::default().cache_hit_percent(), 0);
        // Everything paid for, nothing cached.
        assert_eq!(usage(1_000, 0).cache_hit_percent(), 0);
        // Three quarters served from cache - the denominator is prompt + read, the tokens
        // the prefix actually cost to serve. Dividing by `prompt_tokens` alone would report
        // 300% here, and dividing by `total_tokens` would fold completion tokens into a
        // figure about the PROMPT.
        assert_eq!(usage(250, 750).cache_hit_percent(), 75);
        // Fully cached.
        assert_eq!(usage(0, 900).cache_hit_percent(), 100);
        // Truncation is downward, so the figure never overstates the saving.
        assert_eq!(usage(2, 1).cache_hit_percent(), 33);
        // An absurd restored figure. This is the case that found the defect: the numerator
        // was a `saturating_mul(100)` in `u64`, which pins at `u64::MAX` once the cache read
        // passes ~1.8e17 while the denominator keeps growing - so a fully-cached run reported
        // ONE percent. Counts arrive from a checkpoint file, and this module already treats
        // that input as hostile in three other places.
        assert_eq!(
            usage(0, u64::MAX).cache_hit_percent(),
            100,
            "a saturated numerator over an unsaturated denominator inverts the reading"
        );
        assert_eq!(usage(u64::MAX, u64::MAX).cache_hit_percent(), 50);
    }

    use super::*;

    #[test]
    fn every_step_kind_wire_token_is_pinned() {
        // `StepKind` is `#[non_exhaustive]`, so `tests/wire_compatibility.rs` - an external
        // crate - cannot match it exhaustively and cannot be forced to stay complete. Its
        // table over there lists three kinds and would keep passing at three of four.
        //
        // These tokens are inside every stored step record, so a rename does not fail: it
        // makes yesterday's audit trail unreadable.
        let all = [
            (StepKind::Invoke, "invoke"),
            (StepKind::Finish, "finish"),
            (StepKind::Note, "note"),
        ];
        for (kind, token) in all {
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                serde_json::json!(token),
                "StepKind wire token changed"
            );
            assert_eq!(
                serde_json::from_value::<StepKind>(serde_json::json!(token)).unwrap(),
                kind
            );
        }
        let distinct: std::collections::BTreeSet<&str> =
            all.iter().map(|(_, token)| *token).collect();
        assert_eq!(distinct.len(), all.len(), "two kinds share a wire token");

        // Exhaustive by construction - a new kind fails to compile until it is pinned above.
        for (kind, _) in all {
            match kind {
                StepKind::Invoke | StepKind::Finish | StepKind::Note => {}
            }
        }
    }
    use serde_json::json;

    #[test]
    fn attribution_renders_provider_over_model_and_round_trips() {
        let attribution = Attribution::new("gpt-4o-mini", "openai");
        assert_eq!(attribution.to_string(), "openai/gpt-4o-mini");
        let json = serde_json::to_string(&attribution).unwrap();
        assert_eq!(
            serde_json::from_str::<Attribution>(&json).unwrap(),
            attribution
        );
        assert_eq!(Attribution::default(), Attribution::new("", ""));
    }

    #[test]
    fn usage_totals_saturate() {
        let usage = Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
            ..Usage::default()
        };
        assert_eq!(usage.total_tokens(), 15);
        let absurd = Usage {
            prompt_tokens: u64::MAX,
            completion_tokens: u64::MAX,
            ..Usage::default()
        };
        assert_eq!(absurd.total_tokens(), u64::MAX);
        assert_eq!(Usage::default().total_tokens(), 0);
    }

    #[test]
    fn step_records_deserialize_without_the_attribution_fields() {
        // A step persisted before attribution existed still loads.
        let json = r#"{
            "seq": 1, "kind": "invoke", "tool": "lookup", "title": "Tool: lookup",
            "input": {"k": 1}, "evidence": {"rows": 2}, "note": null,
            "source": "model+tool", "duration": null
        }"#;
        let step: StepRecord = serde_json::from_str(json).unwrap();
        assert_eq!(step.seq, 1);
        assert_eq!(step.kind, StepKind::Invoke);
        assert!(step.attribution.is_none());
        assert!(step.prompt_version.is_none());

        // And a fully-populated record round-trips.
        let full = StepRecord {
            seq: 2,
            kind: StepKind::Finish,
            tool: None,
            title: "Finished".into(),
            input: None,
            evidence: Some(json!({"verdict": "good"})),
            note: Some("done".into()),
            source: "model".into(),
            duration: Some(Duration::from_millis(3)),
            attribution: Some(Attribution::new("m", "p")),
            prompt_version: Some("v3".into()),
            run_id: None,
            realm: None,
            principal: None,
            recorded_at_ms: None,
            scope: None,
        };
        let round_tripped: StepRecord =
            serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
        assert_eq!(round_tripped, full);
    }

    #[test]
    fn the_constructor_chain_builds_the_same_record_as_the_full_literal() {
        // Guards the growth path of the durable audit record: the constructor exists so
        // a fixture or replay harness survives the NEXT field addition without a source
        // break. If a `with_*` sets the wrong field, or a new field gets no `with_*` and
        // silently defaults to something the literal does not, whole-value equality
        // against the exhaustive literal catches it here.
        let built = StepRecord::new(2, StepKind::Finish, "Finished")
            .with_tool("lookup")
            .with_input(json!({"k": 1}))
            .with_evidence(json!({"verdict": "good"}))
            .with_note("done")
            .with_source("model")
            .with_duration(Duration::from_millis(3))
            .with_attribution(Attribution::new("m", "p"))
            .with_prompt_version("v3");
        let literal = StepRecord {
            seq: 2,
            kind: StepKind::Finish,
            tool: Some("lookup".into()),
            title: "Finished".into(),
            input: Some(json!({"k": 1})),
            evidence: Some(json!({"verdict": "good"})),
            note: Some("done".into()),
            source: "model".into(),
            duration: Some(Duration::from_millis(3)),
            attribution: Some(Attribution::new("m", "p")),
            prompt_version: Some("v3".into()),
            run_id: None,
            realm: None,
            principal: None,
            recorded_at_ms: None,
            scope: None,
        };
        assert_eq!(built, literal);
    }

    #[test]
    fn a_bare_constructed_record_keeps_the_persisted_wire_shape() {
        // The record is durable data: its serialized shape must not move, whichever way
        // it was built. A constructor that renamed a field, dropped one, or invented a
        // default serde does not write would corrupt every existing reader, so the bare
        // constructor's JSON is pinned field by field.
        let bare = StepRecord::new(1, StepKind::Note, "Session stopped");
        let value = serde_json::to_value(&bare).unwrap();
        assert_eq!(
            value,
            json!({
                "seq": 1,
                "kind": "note",
                "tool": null,
                "title": "Session stopped",
                "input": null,
                "evidence": null,
                "note": null,
                "source": "",
                "duration": null,
                "attribution": null,
                "prompt_version": null,
            })
        );
        // And it round-trips through the same shape.
        let read_back: StepRecord = serde_json::from_value(value).unwrap();
        assert_eq!(read_back, bare);
    }

    #[test]
    fn every_step_kind_round_trips_in_snake_case() {
        for (kind, text) in [
            (StepKind::Invoke, "\"invoke\""),
            (StepKind::Finish, "\"finish\""),
            (StepKind::Note, "\"note\""),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), text);
            assert_eq!(serde_json::from_str::<StepKind>(text).unwrap(), kind);
        }
    }
}
