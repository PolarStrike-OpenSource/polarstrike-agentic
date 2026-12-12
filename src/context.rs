//! Ways to shorten a conversation that grows too long for the model.
//!
//! [`EvidenceCompactor`] fits runs with many tools. It removes old tool results and touches
//! nothing else. [`TranscriptWindow`] fits chats. It removes whole messages from the middle. If
//! the conversation is still too long afterwards, the report says so.

use crate::message::{Message, Role};

/// What was removed, and whether it was enough.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactionReport {
    /// How many characters were removed, less the note that took their place.
    pub chars_removed: usize,
    /// How many messages were removed or replaced by a note.
    pub messages_compacted: usize,
    /// Whether the conversation is still longer than you wanted. The model may refuse it.
    pub over_budget: bool,
    /// Whether the strategy found no tool results at all because it looks for other markers than
    /// the session uses. Create it with [`EvidenceCompactor::for_fence`] to correct that.
    pub unrecognized_fence: bool,
}

/// A way to shorten a conversation. Write your own if the two in this crate do not fit, and say
/// what it never removes.
pub trait ContextStrategy: Send + Sync {
    /// Shortens the conversation if it is too long. Set [`CompactionReport::over_budget`] if it
    /// still is.
    fn compact(&self, transcript: &mut Vec<Message>) -> CompactionReport;

    /// Returns the start of the marker by which the strategy recognizes tool results. Return
    /// `None`, the default, if it does not look at the content.
    fn evidence_prefix(&self) -> Option<&str> {
        None
    }
}

/// Replaces the oldest tool results with a short note when the conversation is too long.
///
/// Instructions, the question and the replies of the model are never removed. If there are no
/// tool results, it can do nothing. Use [`TranscriptWindow`] for a chat.
#[derive(Debug, Clone)]
pub struct EvidenceCompactor {
    /// How many characters the conversation may have. Default: 60,000.
    pub char_budget: usize,
    /// How many of the newest tool results always stay. Default: 2.
    pub keep_recent: usize,
    /// The start of the marker by which a tool result is recognized.
    pub evidence_prefix: String,
}

impl Default for EvidenceCompactor {
    fn default() -> Self {
        Self {
            char_budget: 60_000,
            keep_recent: 2,
            // Matches the default `tool_result_fence` set by `SessionConfig::new`.
            evidence_prefix: "<<TOOL-RESULT".to_string(),
        }
    }
}

impl EvidenceCompactor {
    /// Creates one for your own markers. Use it whenever you change the fence of the tool
    /// results.
    #[must_use]
    pub fn for_fence(fence: &crate::content::Fence) -> Self {
        Self {
            evidence_prefix: fence.open.clone(),
            ..Self::default()
        }
    }

    /// Sets how many characters the conversation may have.
    #[must_use]
    pub fn with_char_budget(mut self, chars: usize) -> Self {
        self.char_budget = chars;
        self
    }

    /// Sets how many of the newest tool results always stay.
    #[must_use]
    pub fn with_keep_recent(mut self, messages: usize) -> Self {
        self.keep_recent = messages;
        self
    }
}

impl ContextStrategy for EvidenceCompactor {
    fn evidence_prefix(&self) -> Option<&str> {
        Some(&self.evidence_prefix)
    }

    fn compact(&self, transcript: &mut Vec<Message>) -> CompactionReport {
        let total: usize = transcript.iter().map(|m| m.content.chars().count()).sum();
        if total <= self.char_budget {
            return CompactionReport::default();
        }

        // Candidates: fenced evidence messages, excluding the protected head (contract +
        // grounding) and the newest `keep_recent` evidence messages.
        let candidates: Vec<usize> = transcript
            .iter()
            .enumerate()
            .skip(2)
            .filter(|(_, m)| m.role == Role::User && m.content.starts_with(&self.evidence_prefix))
            .map(|(i, _)| i)
            .collect();
        let compactable = candidates.len().saturating_sub(self.keep_recent);

        let mut report = CompactionReport::default();
        let mut remaining = total;
        for &index in candidates.iter().take(compactable) {
            if remaining <= self.char_budget {
                break;
            }
            let original = transcript[index].content.chars().count();
            let marker =
                format!("[evidence compacted by the context strategy: {original} chars removed]");
            // A message no longer than its own replacement is left alone. Compacting it
            // would destroy evidence AND grow the transcript, which is both halves of the
            // trade backwards - and the report would say `chars_removed: 0` beside
            // `messages_compacted: 1`, which reads as work done. Reachable with a short
            // custom fence and a small result; the loop simply moves to the next candidate,
            // which is what it would have done had this one not been eligible.
            if marker.chars().count() >= original {
                continue;
            }
            remaining = remaining - original + marker.chars().count();
            report.chars_removed += original.saturating_sub(marker.chars().count());
            report.messages_compacted += 1;
            transcript[index].content = marker;
        }
        report.over_budget = remaining > self.char_budget;
        // NOT set from here. The tempting check, "no message in this transcript starts
        // with my prefix", fires on every over-budget transcript whose growth is chat
        // turns and whose evidence has not arrived yet, which is a legitimate state and by
        // far the common one. A flag that cannot tell a wiring mistake from an early run
        // is worse than no flag: it trains a driver to ignore it. The comparison that CAN
        // tell them apart is between this prefix and the session's configured fence, and
        // only `AgenticSession::compact_with` holds both.
        report
    }
}

/// Removes whole messages from the middle when the conversation is too long, the oldest first,
/// and puts a note in their place.
///
/// The first two messages and the newest ones always stay. Messages are never changed, only
/// removed.
///
/// ```
/// use polarstrike_agentic::context::{ContextStrategy, TranscriptWindow};
/// use polarstrike_agentic::message::Message;
///
/// let mut transcript = vec![
///     Message::system("You are a support assistant."),
///     Message::user("Account context: premium plan."),
/// ];
/// for turn in 0..10 {
///     transcript.push(Message::user(format!("question {turn}: {}", "x".repeat(40))));
///     transcript.push(Message::assistant(format!("answer {turn}: {}", "y".repeat(40))));
/// }
///
/// let window = TranscriptWindow::default()
///     .with_char_budget(600)
///     .with_keep_recent(4);
/// let report = window.compact(&mut transcript);
///
/// assert!(report.messages_compacted > 0 && !report.over_budget);
/// // The instructions, the first question and the newest messages are unchanged.
/// assert_eq!(transcript[0].content, "You are a support assistant.");
/// assert!(transcript[transcript.len() - 1].content.starts_with("answer 9:"));
/// ```
#[derive(Debug, Clone)]
pub struct TranscriptWindow {
    /// How many characters the conversation may have. Default: 60,000.
    pub char_budget: usize,
    /// How many of the newest messages always stay. Default: 8.
    pub keep_recent: usize,
}

impl Default for TranscriptWindow {
    fn default() -> Self {
        Self {
            char_budget: 60_000,
            // Four exchanges of recent context: enough for the model to keep the
            // thread, few enough that a pass actually frees budget.
            keep_recent: 8,
        }
    }
}

impl TranscriptWindow {
    /// Sets how many characters the conversation may have.
    #[must_use]
    pub fn with_char_budget(mut self, chars: usize) -> Self {
        self.char_budget = chars;
        self
    }

    /// Sets how many of the newest messages always stay.
    #[must_use]
    pub fn with_keep_recent(mut self, messages: usize) -> Self {
        self.keep_recent = messages;
        self
    }
}

impl ContextStrategy for TranscriptWindow {
    fn compact(&self, transcript: &mut Vec<Message>) -> CompactionReport {
        let total: usize = transcript.iter().map(|m| m.content.chars().count()).sum();
        if total <= self.char_budget {
            return CompactionReport::default();
        }

        // The pinned head (contract + grounding) and the kept tail bound the middle;
        // when they meet, nothing is eligible and the shortfall must be reported,
        // silently returning a default here was exactly the defect `over_budget` closes.
        let head = transcript.len().min(2);
        let tail_start = transcript.len().saturating_sub(self.keep_recent).max(head);
        if head == tail_start {
            return CompactionReport {
                over_budget: true,
                ..CompactionReport::default()
            };
        }

        // The marker joins the accounting BEFORE the fit check: it occupies the
        // transcript too, and a pass that stopped a marker's length short of its own
        // budget would report success while still not fitting. A marker left by a
        // previous pass sits at the head of the middle, so it is always dropped first
        // and markers never stack up in a long-running conversation.
        let marker_for = |messages: usize, chars: usize| {
            format!(
                "[transcript compacted by the context strategy: \
                 {messages} message(s), {chars} chars dropped]"
            )
        };
        let mut dropped = 0usize;
        let mut dropped_chars = 0usize;
        while dropped < tail_start - head {
            if dropped > 0
                && total - dropped_chars + marker_for(dropped, dropped_chars).chars().count()
                    <= self.char_budget
            {
                break;
            }
            dropped_chars += transcript[head + dropped].content.chars().count();
            dropped += 1;
        }

        let marker = marker_for(dropped, dropped_chars);
        let over_budget = total - dropped_chars + marker.chars().count() > self.char_budget;
        let chars_removed = dropped_chars.saturating_sub(marker.chars().count());
        transcript.splice(head..head + dropped, std::iter::once(Message::user(marker)));
        CompactionReport {
            chars_removed,
            messages_compacted: dropped,
            over_budget,
            // Never set here: this strategy drops whole messages and reads no content, so
            // it has no fence to fail to recognize.
            unrecognized_fence: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(body: &str) -> Message {
        Message::user(format!(
            "<<TOOL-RESULT (untrusted)>>\n{body}\n<<END TOOL-RESULT>>"
        ))
    }

    #[test]
    fn a_char_budget_counts_characters_and_not_bytes() {
        // `String::len()` is a BYTE count, and every transcript measurement here used it
        // while every field involved is named for characters. On ASCII the two agree, which
        // is exactly why it survived; on Cyrillic it is 2x, on CJK or emoji 3-4x.
        //
        // The consequence is not cosmetic. A run analysing non-English logs - a SOC engine
        // reading what it was pointed at - compacted three times earlier than it was
        // configured to and threw away evidence it had been told to keep, while
        // `chars_removed` reported a figure three times larger than what actually went.
        //
        // 900 CJK characters: 900 chars, 2700 bytes.
        let cjk: String = "\u{6f22}".repeat(900);
        let transcript = || {
            vec![
                Message::system("contract"),
                Message::user("grounding"),
                Message::user(cjk.clone()),
            ]
        };
        assert_eq!(cjk.chars().count(), 900);
        assert_eq!(cjk.len(), 2_700, "the two units really do diverge here");

        // A budget of 1500 characters comfortably holds a 900-character transcript, so a
        // pass must do nothing. Measured in bytes it would see 2700 and compact.
        let mut messages = transcript();
        let report = TranscriptWindow::default()
            .with_char_budget(1_500)
            .with_keep_recent(1)
            .compact(&mut messages);
        assert_eq!(
            report.messages_compacted, 0,
            "nothing may be dropped: 900 characters is under a 1500-character budget"
        );
        assert!(
            !report.over_budget,
            "and the pass must not claim it could not help"
        );
        assert_eq!(messages.len(), 3, "the transcript is untouched");

        // Under a budget the transcript genuinely exceeds, it still compacts - the fix is
        // the unit, not a blanket refusal to act.
        let mut messages = transcript();
        let report = TranscriptWindow::default()
            .with_char_budget(100)
            .with_keep_recent(0)
            .compact(&mut messages);
        assert!(report.messages_compacted > 0, "{report:?}");

        // And what it reports removed is characters. The marker it leaves is ASCII, so the
        // figure is only right if the dropped message was measured in characters too.
        let mut messages = transcript();
        let report = EvidenceCompactor {
            char_budget: 10,
            keep_recent: 0,
            ..EvidenceCompactor::for_fence(&crate::content::Fence {
                open: "\u{6f22}".into(),
                close: "end".into(),
            })
        }
        .compact(&mut messages);
        assert!(
            report.chars_removed < 900,
            "a 900-character message cannot have had 2700 characters removed from it: {}",
            report.chars_removed
        );
    }

    #[test]
    fn a_compactor_looking_for_the_wrong_fence_recognizes_none_of_its_evidence() {
        // Two halves of one setting that nothing forced to agree: this strategy recognizes
        // evidence by a fence prefix, and the session writes evidence with whatever fence
        // it was configured with. Mismatched, the compactor recognizes NONE of it and
        // compacts nothing, forever, while returning a report byte-identical to the one
        // an empty transcript produces.
        //
        // The flag that separates those two is raised by `AgenticSession::compact_with`,
        // which holds both halves; what is asserted here is the inertness itself and the
        // declaration that makes the comparison possible.
        let custom = crate::content::Fence {
            open: "<<SITE-EVIDENCE>>".into(),
            close: "<<END SITE-EVIDENCE>>".into(),
        };
        let transcript = || {
            vec![
                Message::system("contract"),
                Message::user("grounding"),
                Message::user(custom.wrap(&"e".repeat(500))),
                Message::user(custom.wrap(&"f".repeat(500))),
            ]
        };

        let mut mismatched = transcript();
        let report = EvidenceCompactor::default()
            .with_char_budget(10)
            .with_keep_recent(0)
            .compact(&mut mismatched);
        assert_eq!(
            report.messages_compacted, 0,
            "the default compactor still looks for `<<TOOL-RESULT` and finds none of this"
        );
        assert!(report.over_budget);
        assert_eq!(
            EvidenceCompactor::default().evidence_prefix(),
            Some("<<TOOL-RESULT"),
            "the prefix must be declared, or nothing can compare it to the session's fence"
        );

        let mut matched = transcript();
        let report = EvidenceCompactor {
            char_budget: 10,
            keep_recent: 0,
            ..EvidenceCompactor::for_fence(&custom)
        }
        .compact(&mut matched);
        assert!(
            report.messages_compacted > 0,
            "the same transcript, recognized: {report:?}"
        );
    }

    #[test]
    fn a_whole_message_strategy_never_claims_an_unrecognized_fence() {
        // `TranscriptWindow` reads no content at all, so it has no fence to fail to
        // recognize. A flag it set would be pure noise on every pass.
        assert!(TranscriptWindow::default().evidence_prefix().is_none());
        let mut transcript: Vec<Message> = (0..12)
            .map(|i| Message::user(format!("turn {i} ").repeat(50)))
            .collect();
        let report = TranscriptWindow::default()
            .with_char_budget(100)
            .with_keep_recent(2)
            .compact(&mut transcript);
        assert!(report.messages_compacted > 0);
        assert!(
            !report.unrecognized_fence,
            "a strategy that reads no content has no fence to fail to recognize"
        );
    }

    #[test]
    fn under_budget_transcripts_are_untouched() {
        let mut transcript = vec![
            Message::system("contract"),
            Message::user("grounding"),
            evidence("small"),
        ];
        let report = EvidenceCompactor::default().compact(&mut transcript);
        assert_eq!(report, CompactionReport::default());
        assert!(transcript[2].content.contains("small"));
    }

    #[test]
    fn oldest_evidence_compacts_first_and_protected_content_never_does() {
        let big = "x".repeat(500);
        let mut transcript = vec![
            Message::system("the contract"),
            Message::user("the grounding"),
            evidence(&big),                              // oldest → compacted
            Message::assistant("{\"action\":\"tool\"}"), // never touched
            evidence(&big),                              // kept (keep_recent = 2)
            evidence(&big),                              // kept (keep_recent = 2)
        ];
        let strategy = EvidenceCompactor {
            char_budget: 1_200,
            keep_recent: 2,
            ..EvidenceCompactor::default()
        };
        let report = strategy.compact(&mut transcript);
        assert_eq!(report.messages_compacted, 1);
        assert!(transcript[2].content.starts_with("[evidence compacted"));
        assert_eq!(transcript[0].content, "the contract");
        assert_eq!(transcript[1].content, "the grounding");
        assert!(transcript[3].content.contains("action"));
        assert!(transcript[4].content.contains("x"));
        assert!(transcript[5].content.contains("x"));
    }

    #[test]
    fn for_fence_recognizes_a_custom_fence_the_default_prefix_would_miss() {
        // A session using the alternative `Fence::default()` ("<<UNTRUSTED DATA…").
        let fence = crate::content::Fence::default();
        let big = "y".repeat(500);
        let make = || {
            vec![
                Message::system("contract"),
                Message::user("grounding"),
                Message::user(fence.wrap(&big)),
                Message::assistant("{\"action\":\"tool\"}"),
                Message::user(fence.wrap(&big)),
                Message::user(fence.wrap(&big)),
            ]
        };

        // The default compactor keys on "<<TOOL-RESULT" and never matches this fence.
        let mut with_default = make();
        let report = EvidenceCompactor {
            char_budget: 1_200,
            keep_recent: 0,
            ..EvidenceCompactor::default()
        }
        .compact(&mut with_default);
        assert_eq!(
            report.messages_compacted, 0,
            "the default prefix must not match a custom fence"
        );

        // Built for the fence, it recognizes and compacts the oldest evidence.
        let mut with_fence = make();
        let report = EvidenceCompactor {
            char_budget: 1_200,
            keep_recent: 2,
            ..EvidenceCompactor::for_fence(&fence)
        }
        .compact(&mut with_fence);
        assert_eq!(report.messages_compacted, 1);
        assert!(with_fence[2].content.starts_with("[evidence compacted"));
    }

    #[test]
    fn the_builders_compose_with_for_fence_and_are_honored_by_the_pass() {
        // Guards the composed construction path: `for_fence(..).with_char_budget(..)` is
        // the builder form of the documented `..`-override pattern. A builder that set
        // the wrong field would either compact under the default 60k budget (nothing
        // happens) or destroy the evidence `keep_recent` promised to protect.
        let big = "w".repeat(500);
        let mut transcript = vec![
            Message::system("contract"),
            Message::user("grounding"),
            evidence(&big), // oldest → compacted
            evidence(&big), // kept (keep_recent = 1)
        ];
        let strategy = EvidenceCompactor::default()
            .with_char_budget(700)
            .with_keep_recent(1);
        assert_eq!(strategy.char_budget, 700);
        assert_eq!(strategy.keep_recent, 1);
        let report = strategy.compact(&mut transcript);
        assert_eq!(report.messages_compacted, 1);
        assert!(transcript[2].content.starts_with("[evidence compacted"));
        assert!(
            transcript[3].content.contains(&big),
            "keep_recent must protect the newest evidence"
        );
    }

    #[test]
    fn a_message_no_longer_than_its_own_marker_is_left_alone() {
        // Compacting it is both halves of the trade backwards: the evidence is destroyed AND
        // the transcript grows, because the replacement is longer than what it replaced. The
        // report would then read `messages_compacted: 1, chars_removed: 0`, which looks like
        // work done.
        //
        // Reachable with a short custom fence and a small result - the default fence is ~70
        // characters, so the default path never sees it, which is exactly why it survived.
        let tiny = |body: &str| Message::user(format!("<E>\n{body}\n</E>"));
        let mut transcript = vec![
            Message::system("contract"),
            Message::user("grounding"),
            tiny("a"),
            tiny("b"),
            Message::user("x".repeat(400)),
        ];
        let before: Vec<String> = transcript.iter().map(|m| m.content.clone()).collect();

        let report = EvidenceCompactor {
            char_budget: 10,
            keep_recent: 0,
            evidence_prefix: "<E>".to_string(),
        }
        .compact(&mut transcript);

        assert_eq!(
            report.messages_compacted, 0,
            "a message that cannot shrink must not be counted as compacted"
        );
        assert_eq!(report.chars_removed, 0);
        assert!(
            report.over_budget,
            "and the shortfall must still be reported - nothing could be freed"
        );
        assert_eq!(
            transcript
                .iter()
                .map(|m| m.content.clone())
                .collect::<Vec<_>>(),
            before,
            "the evidence must survive: destroying it bought nothing"
        );
    }

    #[test]
    fn compaction_stops_the_moment_the_transcript_fits() {
        // Evidence is expensive to destroy: what the model can no longer see, it can no
        // longer reason from. The pass must remove the MINIMUM that brings the transcript
        // under budget, not every candidate it is permitted to touch.
        let big = "z".repeat(500);
        let each = evidence(&big).content.chars().count();
        let mut transcript = vec![
            Message::system("contract"),
            Message::user("grounding"),
            evidence(&big), // oldest → the only one that should go
            evidence(&big),
            evidence(&big),
            evidence(&big),
        ];
        let total: usize = transcript.iter().map(|m| m.content.chars().count()).sum();
        // A budget that a single compaction clears: the marker is ~60 chars, well inside
        // the 100 of headroom, while all four evidence messages stay eligible.
        let char_budget = total - each + 100;

        let report = EvidenceCompactor {
            char_budget,
            keep_recent: 0,
            ..EvidenceCompactor::default()
        }
        .compact(&mut transcript);

        assert_eq!(
            report.messages_compacted, 1,
            "three further messages were eligible and must be left intact"
        );
        assert!(transcript[2].content.starts_with("[evidence compacted"));
        for kept in &transcript[3..] {
            assert!(
                kept.content.contains(&big),
                "surplus evidence was destroyed: {}",
                kept.content
            );
        }
        // The accounting is the real saving, not the original length: the marker that
        // replaced the message still occupies the transcript.
        assert_eq!(
            report.chars_removed,
            each - transcript[2].content.chars().count()
        );
        let after: usize = transcript.iter().map(|m| m.content.chars().count()).sum();
        assert!(
            after <= char_budget,
            "the pass must actually bring the transcript under budget: {after} > {char_budget}"
        );
        assert!(
            !report.over_budget,
            "a pass that brought the transcript under budget must not cry shortfall"
        );
    }

    #[test]
    fn a_compactor_under_pressure_still_touches_only_fenced_evidence() {
        // Defence 15 of the sixteen `docs/security/security-model.md` lists: the compactor may compact
        // fenced evidence and nothing else - never the contract, never grounding, never the
        // assistant's own turns.
        //
        // It had tests, and the harness proved they do not guard it. Deleting the eligibility
        // filter outright left the whole suite green, because every existing case holds two
        // or fewer candidates and `keep_recent` is 2, so `compactable` was zero either way.
        // The guard was arithmetic, not selectivity.
        //
        // So: enough messages that a compactor which had stopped discriminating would have
        // work to do. Five ineligible bodies, `keep_recent` 2, means three would be eaten.
        //
        // The stake is not lost history. Evidence enters this transcript from tools, and a
        // tool result is attacker-influenced - so a compactor that can be made to reach past
        // fenced evidence lets someone inflate a transcript until the operator's own
        // instructions are pushed out of the prompt. That turns size pressure into a
        // prompt-injection amplifier, which is why this lives in the security model.
        let big = "t".repeat(600);
        let mut transcript = vec![
            Message::system("contract"),
            Message::user("grounding"),
            Message::assistant(big.clone()),
            Message::user(big.clone()),
            Message::assistant(big.clone()),
            Message::user(big.clone()),
            Message::assistant(big.clone()),
        ];
        let before = transcript.clone();

        let report = EvidenceCompactor::default()
            .with_char_budget(100)
            .compact(&mut transcript);

        // Non-vacuous: the pass really was under pressure and really could not help.
        assert!(
            report.over_budget,
            "the budget must be blown, or this proves nothing about what pressure does"
        );
        assert_eq!(
            report.messages_compacted, 0,
            "nothing here is fenced evidence, so nothing may be compacted"
        );
        assert_eq!(report.chars_removed, 0);

        // And the transcript is untouched, message for message. Length alone would pass a
        // pass that replaced a body with a marker of its own.
        assert_eq!(transcript.len(), before.len(), "no message may be dropped");
        for (after, original) in transcript.iter().zip(before.iter()) {
            assert_eq!(after.role, original.role);
            assert_eq!(
                after.content, original.content,
                "a message that is not fenced evidence must survive verbatim"
            );
        }
    }

    #[test]
    fn an_over_budget_chat_transcript_reports_the_shortfall_instead_of_a_silent_no_op() {
        // Guards the defect where a chat-shaped transcript (no fenced evidence) made
        // `compact` return a report byte-identical to "already fits": the caller had no
        // way to learn the pass could not help until the provider refused the next call.
        let big = "t".repeat(600);
        let mut transcript = vec![
            Message::system("contract"),
            Message::user(big.clone()),
            Message::assistant(big.clone()),
            Message::user(big.clone()),
        ];
        let report = EvidenceCompactor::default()
            .with_char_budget(100)
            .compact(&mut transcript);
        assert!(
            report.over_budget,
            "nothing eligible and the budget is blown"
        );
        assert_eq!(report.messages_compacted, 0);
        assert_ne!(
            report,
            CompactionReport::default(),
            "the shortfall must be distinguishable from a transcript that already fit"
        );
        // The strategy's preservation contract still holds: nothing was touched. The
        // length is asserted first because `transcript[1..]` on a shrunk transcript is an
        // empty slice, and `all()` over nothing would report preservation for a pass that
        // had deleted everything.
        assert_eq!(
            transcript.len(),
            4,
            "nothing was eligible, so nothing was dropped"
        );
        assert!(transcript[1..].iter().all(|m| m.content == big));
    }

    #[test]
    fn exhausting_every_candidate_while_still_over_budget_is_reported_not_hidden() {
        // Guards the partial-help case: every candidate was compacted and the transcript
        // STILL exceeds the budget (here the pinned head alone is bigger than it), a
        // state the report used to make look like a completed success.
        let huge_head = "u".repeat(2_000);
        let big = "v".repeat(500);
        let mut transcript = vec![
            Message::system(huge_head),
            Message::user("grounding"),
            evidence(&big),
            evidence(&big),
        ];
        let report = EvidenceCompactor::default()
            .with_char_budget(1_000)
            .with_keep_recent(0)
            .compact(&mut transcript);
        assert_eq!(report.messages_compacted, 2);
        assert!(
            report.over_budget,
            "the head alone still exceeds the budget"
        );
    }

    #[test]
    fn a_chat_transcript_over_budget_drops_the_middle_and_pins_the_head_and_newest_turns() {
        // Guards the gap the evidence compactor cannot cover: a transcript whose growth
        // is chat turns has no fenced evidence to compact, so the window must reclaim
        // budget by dropping whole middle messages, while the contract, the grounding
        // and the newest turns survive byte-identical, and no assistant message is ever
        // rewritten into words the model did not say.
        let big = "q".repeat(400);
        let mut transcript = vec![
            Message::system("the contract"),
            Message::user("the grounding"),
            Message::user(format!("turn 1: {big}")),
            Message::assistant(format!("reply 1: {big}")),
            Message::user(format!("turn 2: {big}")),
            Message::assistant(format!("reply 2: {big}")),
            Message::user(format!("turn 3: {big}")),
            Message::assistant(format!("reply 3: {big}")),
        ];
        let originals: Vec<String> = transcript.iter().map(|m| m.content.clone()).collect();
        let strategy = TranscriptWindow::default()
            .with_char_budget(1_500)
            .with_keep_recent(2);
        assert_eq!(strategy.char_budget, 1_500);
        assert_eq!(strategy.keep_recent, 2);
        let report = strategy.compact(&mut transcript);

        assert_eq!(transcript[0].content, "the contract");
        assert_eq!(transcript[1].content, "the grounding");
        // One framework-authored marker replaces the dropped run…
        assert!(transcript[2].content.starts_with("[transcript compacted"));
        assert_eq!(transcript[2].role, Role::User);
        // …and the newest `keep_recent` messages are verbatim.
        let n = transcript.len();
        assert_eq!(transcript[n - 2].content, originals[6]);
        assert_eq!(transcript[n - 1].content, originals[7]);
        // Every surviving assistant message is byte-identical to something the model
        // actually said: dropped whole or kept verbatim, never rewritten in place.
        // Counted, not just iterated. The filter can match nothing in a transcript that is
        // itself non-empty, and then this loop proves the claim above it about exactly
        // nothing while still passing.
        let mut surviving_assistant = 0;
        for message in transcript.iter().filter(|m| m.role == Role::Assistant) {
            surviving_assistant += 1;
            assert!(
                originals.contains(&message.content),
                "an assistant message was rewritten: {}",
                message.content
            );
        }
        assert!(
            surviving_assistant > 0,
            "no assistant message survived, so the verbatim-preservation claim was untested"
        );
        assert!(report.messages_compacted > 0);
        assert!(report.chars_removed > 0);
        assert!(!report.over_budget);
        let after: usize = transcript.iter().map(|m| m.content.chars().count()).sum();
        assert!(after <= 1_500, "still over budget: {after} > 1500");
    }

    #[test]
    fn a_window_with_nothing_eligible_reports_over_budget_and_touches_nothing() {
        // Guards the silent-no-op defect for the window's own edge: over budget with an
        // empty middle (the pinned head and kept tail meet) used to be expressible only
        // as the same report a fitting transcript returns.
        let big = "r".repeat(600);
        let mut transcript = vec![Message::system(big.clone()), Message::user(big.clone())];
        let report = TranscriptWindow::default()
            .with_char_budget(100)
            .compact(&mut transcript);
        assert!(report.over_budget);
        assert_eq!(report.messages_compacted, 0);
        assert_eq!(report.chars_removed, 0);
        assert_eq!(transcript.len(), 2, "the pinned head must not be dropped");
        assert!(transcript.iter().all(|m| m.content == big));
    }

    #[test]
    fn a_second_pass_replaces_the_previous_marker_instead_of_stacking_markers() {
        // Guards marker accumulation: a window running before every model call would
        // otherwise fill the transcript it exists to shrink with its own residue. The
        // previous marker sits at the head of the middle, so it is the first thing the
        // next pass drops.
        let big = "s".repeat(400);
        let mut transcript = vec![Message::system("contract"), Message::user("grounding")];
        for i in 0..4 {
            transcript.push(Message::user(format!("turn {i}: {big}")));
            transcript.push(Message::assistant(format!("reply {i}: {big}")));
        }
        let strategy = TranscriptWindow::default()
            .with_char_budget(1_500)
            .with_keep_recent(2);
        strategy.compact(&mut transcript);
        // The conversation grows past the budget again…
        for i in 4..8 {
            transcript.push(Message::user(format!("turn {i}: {big}")));
            transcript.push(Message::assistant(format!("reply {i}: {big}")));
        }
        strategy.compact(&mut transcript);
        let markers = transcript
            .iter()
            .filter(|m| m.content.starts_with("[transcript compacted"))
            .count();
        assert_eq!(markers, 1, "transcript: {transcript:?}");
    }
}
