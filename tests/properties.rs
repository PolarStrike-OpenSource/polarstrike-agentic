//! Property tests: invariants that must hold for *any* input, not just the examples someone
//! thought to write down.
//!
//! The unit tests next to each function prove it behaves on the cases the author imagined.
//! That is exactly the blind spot: the inputs a library actually fails on are the ones nobody
//! imagined. These tests generate thousands of inputs -- including the shapes that break
//! character handling, such as multi-byte characters, combining marks, astral-plane emoji,
//! whitespace-free runs and text that is entirely whitespace -- and assert the *contract*
//! rather than a specific output.
//!
//! No proptest dependency, deliberately. The crate is dependency-light on purpose and already
//! hand-rolls its test scaffolding (see `src/testing.rs`, a real HTTP server on a real socket).
//! A seeded xorshift generator gives the same coverage for these pure functions and, unlike a
//! shrinking framework, is perfectly reproducible from the printed seed with no artifact file:
//! every failure message below carries the exact input that produced it.

use polarstrike_agentic::content::{Fence, chunk_text, estimate_tokens, truncate_chars};
use polarstrike_agentic::template::{PromptTemplate, TemplateError, TemplateValues};

/// A deterministic xorshift64* generator. Seeded per-property so a failure in one does not
/// change the inputs the others see.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        // Any non-zero seed works; xorshift is degenerate at zero.
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next_u64() % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// Characters chosen to break naive byte-indexing: 1-, 2-, 3- and 4-byte UTF-8, combining
/// marks, several kinds of whitespace, and a zero-width joiner sequence.
const ALPHABET: &[&str] = &[
    "a",
    "b",
    "Z",
    "9",
    "_",
    "-",
    ".",
    ",",
    "/",
    " ",
    "  ",
    "\t",
    "\n",
    "\r\n",
    "é",
    "ü",
    "ß", // 2-byte
    "日",
    "本",
    "語",
    "€", // 3-byte
    "🎯",
    "🧪",
    "👩‍💻",        // 4-byte and a ZWJ sequence
    "a\u{0301}", // 'a' + combining acute: two chars, one grapheme
];

/// Build a random string of up to `max_units` alphabet pieces. The length is drawn inside
/// so a call site cannot borrow the generator twice in one expression.
fn text(rng: &mut Rng, max_units: usize) -> String {
    let units = rng.below(max_units);
    let mut s = String::new();
    for _ in 0..units {
        // Turbofish, not a deref. `pick<T>` is not `?Sized`, so with `T` left to inference
        // 1.88 reads it as `str` from this argument position and rejects the `&[&str]`
        // slice, while current stable reads `&str` and auto-derefs. Writing `*rng.pick(..)`
        // satisfies 1.88 and then trips clippy::explicit_auto_deref on stable, the two
        // tools disagree, so neither spelling works. Pinning `T` removes the inference
        // question entirely and both accept it.
        s.push_str(rng.pick::<&str>(ALPHABET));
    }
    s
}

// ---------------------------------------------------------------------------------------
// chunk_text
// ---------------------------------------------------------------------------------------

/// Every chunk fits the window, no chunk is empty, and -- the strong one -- removing the
/// declared overlap from each chunk after the first reconstructs the input EXACTLY.
///
/// That last property is what makes the function safe for RAG: it says chunking loses
/// nothing and duplicates nothing beyond the overlap it promised.
#[test]
fn chunking_covers_the_input_exactly_and_never_exceeds_the_window() {
    let mut rng = Rng::new(0x5EED_0001);

    for case in 0..4_000 {
        let source = text(&mut rng, 60);
        let max_chars = 1 + rng.below(40);
        let overlap = rng.below(max_chars + 5); // deliberately allow overlap >= max_chars
        let chunks = chunk_text(&source, max_chars, overlap);

        let chars: Vec<char> = source.chars().collect();
        let ctx = || {
            format!(
                "case {case}: max_chars={max_chars} overlap={overlap} source={source:?} chunks={chunks:?}"
            )
        };

        if chars.is_empty() {
            assert!(
                chunks.is_empty(),
                "empty input must yield no chunks -- {}",
                ctx()
            );
            continue;
        }

        assert!(
            !chunks.is_empty(),
            "non-empty input must yield chunks -- {}",
            ctx()
        );

        for chunk in &chunks {
            let len = chunk.chars().count();
            assert!(len <= max_chars, "chunk exceeds the window -- {}", ctx());
            assert!(len > 0, "empty chunk -- {}", ctx());
        }

        // The effective overlap is clamped by the implementation; mirror that here rather
        // than assuming, so the property tracks the documented contract.
        let effective = overlap.min(max_chars / 2);

        let mut rebuilt: String = chunks[0].clone();
        for chunk in &chunks[1..] {
            let tail: String = chunk.chars().skip(effective).collect();
            rebuilt.push_str(&tail);
        }
        assert_eq!(
            rebuilt,
            source,
            "chunking must lose nothing and duplicate nothing beyond the overlap -- {}",
            ctx()
        );
    }
}

/// Chunking terminates and stays proportionate: a pathological input (no whitespace at all,
/// or nothing but whitespace) must not loop forever or explode in chunk count.
#[test]
fn chunking_terminates_and_stays_proportionate_on_pathological_input() {
    let cases = [
        ("x".repeat(10_000), 7usize, 3usize), // no whitespace anywhere
        (" ".repeat(10_000), 7, 3),           // nothing but whitespace
        ("🎯".repeat(5_000), 3, 1),           // every char multi-byte
        ("a\u{0301}".repeat(5_000), 5, 2),    // combining marks
        ("word ".repeat(2_000), 9, 4),        // regular words
        ("x".repeat(1_000), 1, 0),            // minimum window
        ("x".repeat(1_000), 2, 99),           // overlap larger than the window
    ];

    for (source, max_chars, overlap) in cases {
        let chunks = chunk_text(&source, max_chars, overlap);
        let total = source.chars().count();

        // Each step advances by at least max_chars - min(overlap, max_chars/2) >= 1, so the
        // count is bounded. A regression that made progress smaller would blow this up long
        // before it hung the test runner.
        let stride = max_chars - overlap.min(max_chars / 2);
        let bound = total / stride.max(1) + 2;
        assert!(
            chunks.len() <= bound,
            "chunk count {} exceeds bound {bound} for max_chars={max_chars} overlap={overlap}",
            chunks.len()
        );
        // Non-empty input MUST produce chunks. Without this the two assertions here are
        // both vacuously true on an empty result, `len() <= bound` holds for 0 and `all()`
        // holds over nothing, so a regression that made `chunk_text` return nothing for,
        // say, whitespace-only input would pass the very test written for that case.
        assert!(
            !chunks.is_empty(),
            "non-empty input produced no chunks (max_chars={max_chars} overlap={overlap}),              which would make every assertion here vacuous"
        );
        assert!(chunks.iter().all(|c| c.chars().count() <= max_chars));
    }
}

// ---------------------------------------------------------------------------------------
// truncate_chars / estimate_tokens
// ---------------------------------------------------------------------------------------

/// Truncation is char-safe and is always a prefix -- never a byte-sliced fragment.
#[test]
fn truncation_never_exceeds_the_cap_and_is_always_a_prefix() {
    let mut rng = Rng::new(0x5EED_0002);

    for _ in 0..4_000 {
        let source = text(&mut rng, 40);
        let cap = rng.below(50);
        let out = truncate_chars(&source, cap);

        assert!(
            out.chars().count() <= cap,
            "cap exceeded: {source:?} cap={cap}"
        );
        assert!(
            source.starts_with(&out),
            "truncation must be a prefix: {source:?} -> {out:?}"
        );
        if source.chars().count() <= cap {
            assert_eq!(out, source, "under the cap, truncation must be identity");
        } else {
            assert_eq!(
                out.chars().count(),
                cap,
                "over the cap, truncation must fill it"
            );
        }
    }
}

/// The token estimate is monotonic: appending text can never lower it. Budget arithmetic
/// depends on this -- a non-monotonic estimate would let a longer prompt look cheaper and
/// slip past a ceiling.
#[test]
fn the_token_estimate_is_monotonic_under_appending() {
    let mut rng = Rng::new(0x5EED_0003);

    for _ in 0..3_000 {
        let a = text(&mut rng, 30);
        let b = text(&mut rng, 30);
        let joined = format!("{a}{b}");

        assert!(
            estimate_tokens(&joined) >= estimate_tokens(&a),
            "appending lowered the estimate: {a:?} + {b:?}"
        );
        assert!(
            estimate_tokens(&joined) >= estimate_tokens(&b),
            "prepending lowered the estimate: {a:?} + {b:?}"
        );
        // And it is proportionate: ceil(chars/4), never a surprise multiple.
        assert_eq!(estimate_tokens(&joined), joined.chars().count().div_ceil(4));
    }
}

// ---------------------------------------------------------------------------------------
// PromptTemplate
// ---------------------------------------------------------------------------------------

/// For any generated template and any subset of its variables:
///   - render succeeds if and only if every declared variable is supplied,
///   - a missing render names exactly the missing variables,
///   - and every evidence value lands inside the fence.
///
/// The third clause is the security invariant: there is no template shape, and no ordering of
/// bindings, that lets untrusted text reach the model unfenced.
#[test]
fn rendering_succeeds_exactly_when_every_variable_is_supplied_and_evidence_is_always_fenced() {
    let mut rng = Rng::new(0x5EED_0004);
    let names = ["alpha", "beta", "gamma", "delta", "_e", "f2"];
    let fence = Fence::default();

    for case in 0..3_000 {
        // Build a template from literal noise and a random selection of placeholders.
        let mut source = String::new();
        let mut declared: Vec<&str> = Vec::new();
        for _ in 0..rng.below(6) {
            source.push_str(&text(&mut rng, 4).replace(['{', '}'], ""));
            let name = *rng.pick(&names);
            source.push('{');
            source.push_str(name);
            source.push('}');
            if !declared.contains(&name) {
                declared.push(name);
            }
        }
        source.push_str(&text(&mut rng, 4).replace(['{', '}'], ""));

        let template = match PromptTemplate::parse(&source) {
            Ok(t) => t,
            Err(e) => panic!("case {case}: generated template failed to parse: {source:?}: {e}"),
        };
        assert_eq!(
            template.variables().len(),
            declared.len(),
            "case {case}: declared set mismatch for {source:?}"
        );

        // Supply a random subset, marking some values as evidence.
        let mut values = TemplateValues::new();
        let mut supplied: Vec<&str> = Vec::new();
        let mut evidence_bodies: Vec<String> = Vec::new();
        for name in &declared {
            if rng.below(4) == 0 {
                continue; // deliberately withhold this one
            }
            let body = format!("V{}", rng.below(1_000_000));
            if rng.below(2) == 0 {
                values = values.evidence(*name, body.clone());
                evidence_bodies.push(body);
            } else {
                values = values.operator(*name, body);
            }
            supplied.push(name);
        }

        let missing: Vec<String> = declared
            .iter()
            .filter(|n| !supplied.contains(n))
            .map(|n| (*n).to_string())
            .collect();

        match template.render(&values) {
            Ok(rendered) => {
                assert!(
                    missing.is_empty(),
                    "case {case}: render succeeded with {missing:?} unsupplied ({source:?})"
                );
                for body in &evidence_bodies {
                    let at = rendered
                        .find(body.as_str())
                        .unwrap_or_else(|| panic!("case {case}: evidence body {body} vanished"));
                    let open = rendered[..at].rfind(&fence.open);
                    let close_before = rendered[..at].rfind(&fence.close);
                    assert!(
                        open.is_some() && (close_before.is_none() || close_before < open),
                        "case {case}: evidence {body} was rendered OUTSIDE the fence in {rendered:?}"
                    );
                }
            }
            Err(TemplateError::Missing { names }) => {
                let mut expected = missing.clone();
                expected.sort();
                assert_eq!(
                    names, expected,
                    "case {case}: Missing must name exactly the unsupplied variables ({source:?})"
                );
            }
            Err(other) => panic!("case {case}: unexpected error {other} for {source:?}"),
        }
    }
}

/// Parsing never panics, whatever the input. A template is often operator-supplied
/// configuration, so a malformed one must be a typed error and not take the process down.
#[test]
fn parsing_arbitrary_text_never_panics() {
    let mut rng = Rng::new(0x5EED_0005);
    let noisy: &[&str] = &[
        "{", "}", "{{", "}}", "{a}", "{ }", "{1}", "{a b}", "\\", "\u{0}",
    ];

    // Counted across the whole run. Every assertion below sits inside `for name in
    // t.variables()`, so a run in which no generated template ever declared a variable would
    // pass 6,000 iterations having checked nothing, and a change to the generator or the
    // parser could produce exactly that, silently.
    let mut templates_with_variables = 0;
    for _ in 0..6_000 {
        let mut source = String::new();
        for _ in 0..rng.below(12) {
            if rng.below(2) == 0 {
                source.push_str(rng.pick::<&str>(noisy));
            } else {
                source.push_str(rng.pick::<&str>(ALPHABET));
            }
        }
        // The contract is only that this returns -- Ok or Err, never a panic. A malformed
        // template is an expected outcome here, so only the Ok case carries assertions.
        if let Ok(t) = PromptTemplate::parse(&source) {
            // Anything that parses must also render when fully supplied.
            let mut values = TemplateValues::new();
            if !t.variables().is_empty() {
                templates_with_variables += 1;
            }
            for name in t.variables() {
                values = values.operator(name.clone(), "x");
            }
            let rendered = t
                .render(&values)
                .unwrap_or_else(|e| panic!("fully supplied render failed for {source:?}: {e}"));
            // Every declared variable was replaced: no placeholder survives for a name the
            // template itself declared.
            for name in t.variables() {
                assert!(
                    !rendered.contains(&format!("{{{name}}}")),
                    "an unsubstituted placeholder survived: {source:?} -> {rendered:?}"
                );
            }
        }
    }

    assert!(
        templates_with_variables > 0,
        "no generated template declared a variable, so the substitution property was never \
         exercised, the generator or the parser has drifted"
    );
}
