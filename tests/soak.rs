//! Soak tests: what happens after the ten-thousandth run, not the first.
//!
//! Every other test here runs a handful of iterations. That is the wrong shape for the two
//! defects a long-lived service actually dies of, because both are invisible at small N:
//!
//! 1. **Unbounded accumulation.** A ledger, a transcript, or a record buffer that grows per
//!    run looks perfect in a unit test and exhausts memory a week into production. This crate
//!    shipped one: the idempotency ledger grew for the lifetime of the registry.
//! 2. **Quadratic work.** An operation that rescans everything it has already seen is fast
//!    until it isn't. This crate shipped that too: the SSE reader rescanned its whole buffer
//!    per line, which is invisible below a few hundred lines and pathological above it.
//!
//! Neither is caught by asserting a result. Both are caught by running long enough that the
//! shape shows: the tests below assert that **per-iteration cost stays flat** as N grows, and
//! that bounded state stays bounded under sustained pressure.
//!
//! **These run in the ordinary suite.** They were `#[ignore]`d, justified as keeping the
//! normal suite fast, and the whole file takes 0.15s in a debug build. That justification
//! bought nothing and cost everything: no CI job and no script invoked them, so from the day
//! they were written until 2026-08-15 nothing had ever executed them. A test nobody runs is
//! worth exactly what an untested claim is worth, which is the argument this crate makes
//! everywhere else.
//!
//! For a deeper look, `--release --nocapture` prints the measured numbers:
//!
//! ```text
//! cargo test --release --test soak -- --nocapture
//! ```
//!
//! **On timing assertions.** Wall-clock ratios are noisy on a shared machine, so the bounds
//! here are deliberately loose. They are set to catch an ORDER-OF-MAGNITUDE trend (quadratic
//! blowup), not a regression of 30%. A test that fails when the machine is busy teaches people
//! to ignore it, which is worse than not having it, and that matters more now that they run
//! on every `cargo test`, so the two scaling tests take the FASTEST of three trials rather
//! than a single window. See `best_of`. Measured margins today are 6.5x against a 30x bound,
//! 8.1x against 40x, and 1.08x against 8x.

#![cfg(feature = "client")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::tool::{Caller, ToolDenial, tool_async_trait};
use serde_json::{Value, json};

/// A cheap effectful tool: `Idempotency::Once` applies, so every dispatch touches the ledger.
struct Counted(Arc<AtomicUsize>);

#[tool_async_trait]
impl Tool for Counted {
    fn name(&self) -> &str {
        "record"
    }
    fn catalog_line(&self) -> String {
        "record {\"n\":<int>} → records a value".into()
    }
    fn safety(&self) -> Safety {
        Safety::Effectful
    }
    async fn invoke(&self, input: &Value, _context: &ToolContext<'_>) -> Result<Value, ToolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"ok": input.get("n").cloned().unwrap_or(Value::Null)}))
    }
}

/// A caller IS a run: `Caller::new` takes the run id, and the idempotency ledger is keyed by
/// it. Distinct runs are therefore distinct callers - the exact pressure that used to grow the
/// ledger without bound.
fn run(id: usize) -> Caller {
    Caller::new(format!("run-{id}"))
}

/// Time `iterations` calls of `body`, in two halves, and return (first half, second half).
///
/// Comparing halves of the SAME run is the point: it cancels out machine speed, warm-up and
/// build profile, leaving only the trend. A flat cost means the two halves match; quadratic
/// work makes the second half grow without bound.
async fn halves<F, Fut>(iterations: usize, mut body: F) -> (Duration, Duration)
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let half = iterations / 2;
    let start = Instant::now();
    for i in 0..half {
        body(i).await;
    }
    let first = start.elapsed();
    let start = Instant::now();
    for i in half..iterations {
        body(i).await;
    }
    (first, start.elapsed())
}

/// The fastest of `trials` runs of `measure`.
///
/// The minimum, not the mean, and that is the point: scheduler interference, a rival process,
/// a migration between cores, every source of noise here only ever ADDS time. The fastest
/// trial is the one least polluted by things that have nothing to do with the code, while an
/// algorithm that is quadratic is quadratic in all three.
///
/// These tests exist to catch a shape, not to benchmark a machine. Since they now run in the
/// ordinary suite, on whatever else the machine is doing, a single timing window would make
/// them a coin flip, and a flaky test in the main suite is worse than an ignored one,
/// because it teaches people to re-run rather than to read.
fn best_of(trials: usize, mut measure: impl FnMut() -> Duration) -> Duration {
    (0..trials)
        .map(|_| measure())
        .min()
        .expect("at least one trial")
}

fn assert_flat(label: &str, first: Duration, second: Duration) {
    // 8x is deliberately generous: it passes through ordinary noise and still fails hard on
    // anything quadratic, which grows the second half by ~3x per doubling and far more at the
    // scales a real service reaches.
    let ratio = second.as_secs_f64() / first.as_secs_f64().max(1e-9);
    println!("  {label}: first half {first:?}, second half {second:?} (ratio {ratio:.2}x)");
    assert!(
        ratio < 8.0,
        "{label}: per-iteration cost grew {ratio:.2}x between halves - that is the signature \
         of work that rescans or accumulates. first={first:?} second={second:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ledger_is_bounded_by_refusal_and_never_by_silent_eviction() {
    // The ledger once grew for the lifetime of the registry. It is bounded now - but HOW it is
    // bounded is the security-relevant part, and this test exists because I assumed the wrong
    // answer when writing it: I expected eviction, and the run corrected me.
    //
    // Evicting the oldest fingerprint would keep memory flat and silently re-open the exact
    // double-execution window `Idempotency::Once` exists to close. So the registry refuses
    // instead: at capacity, a NEW run is denied with `LedgerFull` and the operator must retire
    // a finished one. Fail-closed, and loud.
    const CAP: usize = 256;
    let executions = Arc::new(AtomicUsize::new(0));
    let registry = ToolRegistry::new()
        .allow_effectful()
        .register(Counted(Arc::clone(&executions)))
        .with_tracked_run_cap(CAP);

    for i in 0..CAP {
        let result = registry.dispatch("record", &json!({"n": i}), &run(i)).await;
        assert!(result.is_ok(), "run {i} is within the cap: {result:?}");
    }

    // One past the cap: refused, not silently accommodated.
    let over = registry
        .dispatch("record", &json!({"n": CAP}), &run(CAP))
        .await;
    match over {
        Err(error) => assert!(
            matches!(error.kind(), ToolDenial::LedgerFull),
            "at capacity a new run must be refused with LedgerFull, got {error:?}"
        ),
        Ok(_) => panic!(
            "the registry accepted run {CAP} beyond its cap of {CAP} - it either grew without              bound or silently evicted a live run's fingerprint, and both are defects"
        ),
    }
    assert_eq!(
        executions.load(Ordering::SeqCst),
        CAP,
        "the refused run must not have executed"
    );

    // Retiring a finished run frees its slot, and the registry accepts work again.
    registry.forget_run("run-0");
    let after = registry
        .dispatch("record", &json!({"n": CAP}), &run(CAP))
        .await;
    assert!(after.is_ok(), "a retired slot must be reusable: {after:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_once_still_holds_after_sustained_pressure() {
    // At-most-once must still hold after the registry has processed a lot of traffic - the
    // property is about the live run, not about how much history preceded it.
    const NOISE: usize = 10_000;
    let executions = Arc::new(AtomicUsize::new(0));
    let registry = ToolRegistry::new()
        .allow_effectful()
        .register(Counted(Arc::clone(&executions)))
        .with_tracked_run_cap(512);
    // Retire each run as it finishes, which is what a real service does: the ledger is
    // bounded by refusal, so an unretired backlog would (correctly) stop accepting work.
    for i in 0..NOISE {
        let id = format!("run-{i}");
        let _ = registry
            .dispatch("record", &json!({"n": i}), &Caller::new(&id))
            .await;
        registry.forget_run(&id);
    }
    let after_noise = executions.load(Ordering::SeqCst);

    // A fresh, exact repeat: the second must be refused as not-repeatable.
    let live = Caller::new("still-running");
    let payload = json!({"n": "the-same-call-twice"});
    let first = registry.dispatch("record", &payload, &live).await;
    assert!(first.is_ok(), "first call must run: {first:?}");
    let second = registry.dispatch("record", &payload, &live).await;
    match second {
        Err(error) => assert!(
            matches!(error.kind(), ToolDenial::NotRepeatable),
            "a repeat must be refused as NotRepeatable, got {error:?}"
        ),
        Ok(value) => panic!("an Idempotency::Once tool executed twice under load: {value:?}"),
    }
    assert_eq!(
        executions.load(Ordering::SeqCst),
        after_noise + 1,
        "the refused repeat must not have executed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn forgetting_a_run_actually_releases_it() {
    // `forget_run` is the documented way a service retires a finished run. If it did not
    // actually release, a long-lived registry would still grow - just more slowly, which is
    // harder to notice.
    const RUNS: usize = 20_000;
    let executions = Arc::new(AtomicUsize::new(0));
    let registry = ToolRegistry::new()
        .allow_effectful()
        .register(Counted(Arc::clone(&executions)))
        .with_tracked_run_cap(usize::MAX); // no eviction: retirement is the only release
    let (first, second) = halves(RUNS, |i| {
        let registry = &registry;
        async move {
            let id = format!("run-{i}");
            let _ = registry
                .dispatch("record", &json!({"n": i}), &Caller::new(&id))
                .await;
            registry.forget_run(&id);
        }
    })
    .await;

    assert_flat("retire-after-use", first, second);
}

#[test]
fn chunking_a_large_document_stays_linear() {
    // The RAG path is where a real corpus meets this crate. `chunk_text` walks the input; a
    // refactor that rescanned per chunk would be invisible on a paragraph and pathological on
    // a policy PDF.
    let unit = "The quick brown fox jumps over the lazy dog. ";
    let small = unit.repeat(2_000); // ~90 KB
    let large = unit.repeat(20_000); // ~900 KB, 10x

    let small_chunks = polarstrike_agentic::content::chunk_text(&small, 512, 64);
    let large_chunks = polarstrike_agentic::content::chunk_text(&large, 512, 64);
    let small_time = best_of(3, || {
        let t0 = Instant::now();
        let _ = polarstrike_agentic::content::chunk_text(&small, 512, 64);
        t0.elapsed()
    });
    let large_time = best_of(3, || {
        let t0 = Instant::now();
        let _ = polarstrike_agentic::content::chunk_text(&large, 512, 64);
        t0.elapsed()
    });

    println!(
        "  chunking: {} chunks in {small_time:?} -> {} chunks in {large_time:?}",
        small_chunks.len(),
        large_chunks.len()
    );
    assert!(
        large_chunks.len() > small_chunks.len() * 8,
        "10x input, ~10x chunks"
    );

    // Linear would be ~10x. Quadratic would be ~100x. 40x leaves room for cache effects at
    // 900 KB while still failing loudly on a quadratic rewrite.
    let ratio = large_time.as_secs_f64() / small_time.as_secs_f64().max(1e-9);
    assert!(
        ratio < 40.0,
        "chunking scaled {ratio:.1}x for 10x input - that is superlinear"
    );
}

#[test]
fn streaming_projection_stays_linear_in_the_reply_length() {
    // Streaming re-projects after every chunk. The first version decoded the WHOLE buffer
    // each time, which is quadratic in the reply: an 11 KB answer spent 13.6 ms of release
    // CPU re-scanning, inline in the streaming callback, and it grew with the square. The
    // projector is stateful now, it resumes where it left off, and this is the guard.
    //
    // Same shape as `chunking_a_large_document_stays_linear` above, and the same warning:
    // a refactor back to stateless re-decoding is invisible on a sentence and pathological
    // on a long answer.
    use polarstrike_agentic::protocol::{JsonProtocol, Protocol, TextAnswer};

    fn project_all(words: usize) -> Duration {
        let body: String = (0..words).map(|i| format!("word{i} ")).collect();
        let full = format!(r#"{{"action":"conclude","answer":"{body}"}}"#);
        let protocol = JsonProtocol::new(TextAnswer::new());
        let mut project = protocol
            .stream_projector()
            .expect("the built-in text spec projects");
        let mut buffer = String::new();
        let started = Instant::now();
        for chunk in full.as_bytes().chunks(8) {
            buffer.push_str(std::str::from_utf8(chunk).expect("chunked on a boundary"));
            let _ = project(&buffer);
        }
        started.elapsed()
    }

    // Warm the allocator so the first measurement is not paying for it.
    let _ = project_all(200);
    let small = best_of(3, || project_all(1_000));
    let large = best_of(3, || project_all(10_000));
    println!("  projection: 1k words in {small:?} -> 10k words in {large:?}");

    // Linear is ~10x. Quadratic is ~100x. 30x leaves room for cache effects at these sizes
    // while still failing loudly on a return to re-decoding the whole buffer.
    assert!(
        large < small * 30,
        "10x the reply took {large:?} against {small:?}, projection is no longer linear"
    );
}
