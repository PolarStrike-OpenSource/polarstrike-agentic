//! What ships must not panic, and the exceptions must be argued rather than accumulated.
//!
//! A library panic is not the library's problem. It is the host's. This crate is meant to sit
//! inside someone else's long-running service, driving models over a network with input written
//! by those models, so an `unwrap` on a malformed reply does not fail a request, it takes down
//! whatever was unlucky enough to embed it. `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]`
//! are already in `src/lib.rs`; there is no lint for this, so it is asserted here.
//!
//! The surface was already clean when this was written: across `src/`, production code contains
//! no `unwrap()`, no `panic!`, no `unreachable!`, and no `todo!`. The sites that remain are
//! listed below with the reason each is sound, and every one of them is a **construction-time**
//! refusal, reached from the host's own setup code, never from anything a model wrote. That is the point of the allowlist,
//! not to permit panics, but to make adding one cost an argument in a diff.
//!
//! **This scans source text, which is crude and deliberate.** It cannot see a slice index or an
//! integer division, and it does not try; it covers the forms that actually appeared in this
//! crate's audits. A test that reads its own repository is unusual, and the alternative is a
//! property nobody checks.

use std::collections::BTreeSet;
use std::path::PathBuf;

/// A panic site that is allowed to exist, and why.
struct Allowed {
    /// Path suffix, so the entry survives a move within the tree but not a move out of it.
    file: &'static str,
    /// The exact text that must appear on the line, so this cannot silently widen.
    snippet: &'static str,
    /// Why it cannot fire. Unused by the assertions, and the reason the entry is reviewable.
    #[allow(dead_code)]
    because: &'static str,
}

const ALLOWED: &[Allowed] = &[
    Allowed {
        file: "src/provider/fallback.rs",
        snippet: "assert!(",
        because: "`FallbackProvider::new` rejects an empty chain at construction. A fallback \
                  with nothing to call is a build-time bug, not a runtime state, and the \
                  method documents it under `# Panics`",
    },
    // The next three are `JsonProtocol::with_verbs`, and they are listed SEPARATELY on
    // purpose. One entry reading `assert!(` for the whole file would excuse every future
    // assertion in `protocol.rs`, which is the largest parsing surface in the crate, and the
    // one place a panic would be reachable from model output. The snippet is the distinctive
    // condition, so each of these is exactly one line.
    Allowed {
        file: "src/protocol.rs",
        snippet: "!invoke.is_empty() && !finish.is_empty()",
        because: "an empty verb matches any object with no `action` field, so every reply \
                  would parse as that verb. Rejected where the verbs are SET, in the host's \
                  setup, never on a parse: nothing a model writes reaches this line",
    },
    Allowed {
        file: "src/protocol.rs",
        snippet: "invoke != finish",
        because: "`parse` tries invoke before finish, so identical verbs mean no conclusion \
                  could ever be recognised. Same argument: a construction bug the caller sees \
                  at startup, documented under `# Panics`",
    },
    Allowed {
        file: "src/protocol.rs",
        snippet: "invoke != self.batch_verb && finish != self.batch_verb",
        because: "a verb shadowing the batch verb turns every batch reply into a violation, \
                  permanently and with nothing naming the cause. Construction-time, and \
                  compared against the FIELD so the guard survives a future setter",
    },
];

/// The forms that have actually shown up in this crate's audits.
const FORMS: &[&str] = &[
    ".unwrap()",
    ".expect(",
    "panic!(",
    "unreachable!(",
    "todo!(",
    "unimplemented!(",
    "assert!(",
    "assert_eq!(",
    "assert_ne!(",
    // Indexing a sequence panics too, and `Vec::remove(0)` is the form of it this crate
    // actually used: one site, in the checkpoint conversion, guarded by a `len() == 1`
    // match arm - the same "safe because of the line next to it" arrangement the two
    // `expect("length checked")` sites had.
    //
    // Scoped to the literal-zero form on purpose. A map's `.remove(key)` cannot panic and
    // there are seven of those in the crate, so sweeping `.remove(` would mean seven
    // allow-list entries all saying "takes a key" - noise that makes the list harder to
    // read for no signal. This is a tripwire for the shape that bit, not a proof that no
    // index can panic: raw `v[i]` is not swept either, because every one in this crate
    // derives its index from iterating the very collection it indexes.
    ".remove(0)",
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_sources(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            found.extend(rust_sources(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
    found
}

/// The part of a source file that ships: everything before the test module.
///
/// The boundary is an ATTRIBUTE on its own line. It used to be `text.find("#[cfg(test)]")`,
/// a plain substring search, and `src/testing.rs` line 11 is a doc comment reading
/// ``It is `#[cfg(test)]` and never ships``, so that file was cut at its own prose. The
/// outcome was right (the module is test-only) for a reason that was not, and any production
/// file whose comment mentioned the attribute would have been truncated at that sentence with
/// nothing to notice: 5,000 scanned lines is a floor far below the ~25,000 actually scanned.
fn production_part(text: &str) -> &str {
    match text
        .lines()
        .position(|line| line.trim_start().starts_with("#[cfg(test)]"))
    {
        Some(index) => {
            let cut: usize = text.lines().take(index).map(|line| line.len() + 1).sum();
            &text[..cut.min(text.len())]
        }
        None => text,
    }
}

/// Modules `lib.rs` declares under a `test` cfg, which therefore never ship.
///
/// `src/testing.rs` is one: `mod testing;` sits under `#[cfg(all(test, feature = "client"))]`,
/// it has no entry in `api/public-api.txt`, and the `expect`s in it are test scaffolding.
/// Skipping it was previously an ACCIDENT, the scan cut each file at the first
/// `#[cfg(test)]` found by plain substring search, and line 11 of that file is a doc comment
/// reading ``It is `#[cfg(test)]` and never ships``. The right answer for the wrong reason:
/// any production file whose prose mentions the attribute would have been truncated at that
/// sentence, and 5,000 scanned lines is a floor loose enough not to notice.
fn test_only_modules() -> BTreeSet<String> {
    let lib = std::fs::read_to_string(root().join("src/lib.rs")).expect("src/lib.rs is readable");
    let mut gated = BTreeSet::new();
    let mut pending: Option<String> = None;
    for line in lib.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[cfg(") {
            pending = Some(trimmed.to_string());
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("mod ")
            .or_else(|| trimmed.strip_prefix("pub mod "))
            && let Some(name) = rest.strip_suffix(';')
        {
            // `test` as a CONDITION, not as a fragment of `feature = "testing"`.
            if pending.as_deref().is_some_and(|cfg| {
                cfg.match_indices("test").any(|(at, _)| {
                    let before = cfg[..at].chars().next_back();
                    let after = cfg[at + 4..].chars().next();
                    !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '"')
                        && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
                })
            }) {
                gated.insert(name.trim().to_string());
            }
        }
        if !trimmed.is_empty() {
            pending = None;
        }
    }
    gated
}

#[test]
fn no_unlisted_panic_site_ships() {
    let sources = rust_sources(&root().join("src"));
    assert!(
        sources.len() > 20,
        "found only {} source files, the walker has gone stale, and one that finds nothing \
         passes this test while checking nothing",
        sources.len()
    );

    let test_only = test_only_modules();
    assert!(
        test_only.contains("testing"),
        "no test-only module was derived from lib.rs, the parse has gone stale, and one that          finds nothing would let a whole test module be scanned as production (or, worse, a          production module be skipped): {test_only:?}"
    );

    let mut found = Vec::new();
    let mut scanned_lines = 0usize;
    for path in &sources {
        if path
            .file_stem()
            .is_some_and(|stem| test_only.contains(&stem.to_string_lossy().to_string()))
        {
            continue;
        }
        let text = std::fs::read_to_string(path).expect("readable source");
        // Everything from the first `#[cfg(test)]` is test code, which is allowed to panic.
        // That is what an assertion IS. This relies on the crate's convention of one test
        // module at the end of a file; the count assertion below is what would notice if
        // that convention changed enough to make this vacuous.
        //
        // Matched as an ATTRIBUTE on its own line, not as a substring -- see
        // `production_part`, which is controlled by `the_test_boundary_is_an_attribute`.
        let production = production_part(&text);
        let relative = path
            .strip_prefix(root())
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");

        let all: Vec<&str> = production.lines().collect();
        for (number, line) in production.lines().enumerate() {
            let trimmed = line.trim_start();
            // Doc comments carry code samples, and `//` carries prose about panics.
            if trimmed.starts_with("//") {
                continue;
            }
            scanned_lines += 1;
            for form in FORMS {
                if !trimmed.contains(form) {
                    continue;
                }
                // The snippet is looked for in the STATEMENT, not just the line. A
                // multi-line `assert!(` puts its condition on the next line, so a line-only
                // match left `assert!(` itself as the only possible snippet -- which excuses
                // every assertion in the file and is exactly the widening this list exists to
                // prevent. Three lines is enough for a wrapped condition and short enough
                // that an entry cannot drift onto an unrelated site.
                let statement = all[number..all.len().min(number + 4)].join(" ");
                let excused = ALLOWED.iter().any(|allowed| {
                    relative.ends_with(allowed.file) && statement.contains(allowed.snippet)
                });
                if !excused {
                    found.push(format!("{relative}:{}  {}", number + 1, trimmed.trim()));
                }
            }
        }
    }

    assert!(
        scanned_lines > 5_000,
        "scanned only {scanned_lines} production lines, this test has gone stale"
    );
    assert!(
        found.is_empty(),
        "panic sites in production code that are not in the allowlist:\n  {}\n\nIf one is \
         genuinely unreachable, add it to ALLOWED in this file with the reason it cannot \
         fire. If it is reachable, return an error instead, this crate runs inside someone \
         else's process.",
        found.join("\n  ")
    );
}

#[test]
fn every_lint_suppression_in_production_states_its_reason() {
    // A `#[allow]` is a rule switched off. This crate argues every other rule it holds,
    // the panic allowlist above carries a `because` for each entry, and three lint
    // suppressions sat in production code with nothing saying why. A bare `#[allow]` is
    // indistinguishable from one somebody added to make a build pass.
    //
    // The check is the stabilised `reason = "..."` field rather than a comment above the
    // attribute: a comment-proximity heuristic passes vacuously whenever the preceding line
    // happens to be a doc comment about something else, which was true of one of the three.
    let mut bare = Vec::new();
    for path in rust_sources(&root().join("src")) {
        let text = std::fs::read_to_string(&path).expect("readable source");
        let production = match text.find("#[cfg(test)]") {
            Some(cut) => &text[..cut],
            None => &text[..],
        };
        let relative = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        for (index, _) in production.match_indices("#[allow(") {
            // The attribute may wrap across lines, so look at the whole item up to its
            // closing `)]` rather than the line the `#[allow(` opened on.
            let rest = &production[index..];
            let end = rest.find(")]").map_or(rest.len(), |at| at + 2);
            if !rest[..end].contains("reason = ") {
                let line = production[..index].lines().count() + 1;
                bare.push(format!("{relative}:{line}"));
            }
        }
    }
    assert!(
        bare.is_empty(),
        "these production lint suppressions state no reason: {bare:?}, add \
         `reason = \"...\"` saying why the lint is wrong here, or remove the suppression"
    );
}

#[test]
fn every_allowlist_entry_still_describes_a_real_site() {
    // An allowlist that outlives what it excuses is worse than none: it reads as review
    // having happened, and quietly re-permits the next thing that matches. Each entry must
    // still find its site.
    let sources = rust_sources(&root().join("src"));
    let mut matched = BTreeSet::new();
    for path in &sources {
        let text = std::fs::read_to_string(path).expect("readable source");
        let production = match text.find("#[cfg(test)]") {
            Some(cut) => &text[..cut],
            None => &text[..],
        };
        let relative = path
            .strip_prefix(root())
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        for (index, allowed) in ALLOWED.iter().enumerate() {
            if relative.ends_with(allowed.file) && production.contains(allowed.snippet) {
                matched.insert(index);
            }
        }
    }
    let stale: Vec<&str> = ALLOWED
        .iter()
        .enumerate()
        .filter(|(index, _)| !matched.contains(index))
        .map(|(_, allowed)| allowed.file)
        .collect();
    assert!(
        stale.is_empty(),
        "allowlist entries that no longer match any production site: {stale:?}, the code was \
         fixed or moved, so delete the entry"
    );
}

/// Detect the one `unwrap_or_default()` that is a panic: the one on a fallible client build.
///
/// Shared by the gate below and by its own control, so what the gate checks and what the
/// control proves it catches cannot drift apart.
fn swallows_a_fallible_build(text: &str) -> Vec<usize> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !line.trim_start().starts_with(".build()") {
            continue;
        }
        // Look past comments and blank lines: a note between the two is exactly where the
        // reasoning for this construct would sit, and it must not hide the construct.
        let next = lines[index + 1..].iter().find(|later| {
            let trimmed = later.trim_start();
            !trimmed.is_empty() && !trimmed.starts_with("//")
        });
        if next.is_some_and(|later| later.contains("unwrap_or_default()")) {
            found.push(index + 1);
        }
    }
    found
}

/// A fallible client build is never swallowed by `unwrap_or_default()`.
///
/// THE DEFECT THIS EXISTS FOR: all six HTTP adapters wrote
/// `Client::builder()...build().unwrap_or_default()`. That reads as graceful degradation and
/// is a panic, `reqwest`'s `Client::default()` is `Client::new()`, which `expect`s the very
/// builder that just failed. Eight of them shipped, and
/// [`no_unlisted_panic_site_ships`] reported zero, because `unwrap_or_default()` is not a
/// panic construct: it is infallible for almost every type in the language. It is a panic
/// *here* because of a property of `reqwest::Client`, and a scan over this crate's own source
/// cannot know that.
///
/// So this cannot be generalised into "no `unwrap_or_default()` on a type whose `Default`
/// panics". That is undecidable from the text. It is pinned to the construct that produced
/// the defect, which is the only honest scope for it: a fallible `build()` whose error is
/// discarded. When a build can fail, the failure belongs at the call, as
/// `Result<Client, String>` and a `?`.
#[test]
fn no_fallible_build_is_swallowed_by_unwrap_or_default() {
    // The control first, against the ORIGINAL text, so a detector that has stopped detecting
    // cannot pass by finding nothing. Written as the six adapters had it, comment and all.
    let original = "        let http = reqwest::Client::builder()\n\
                    \x20           .timeout(Duration::from_secs(120))\n\
                    \x20           .build()\n\
                    \x20           // a note, which must not hide it\n\
                    \x20           .unwrap_or_default();\n";
    assert_eq!(
        swallows_a_fallible_build(original).len(),
        1,
        "the detector no longer catches the construct it was written for"
    );
    assert!(
        swallows_a_fallible_build(
            "        let http = reqwest::Client::builder()\n\
             \x20           .build()\n\
             \x20           .map_err(|why| why.to_string());\n"
        )
        .is_empty(),
        "the detector fires on the corrected form, which would make it noise"
    );

    let sources = rust_sources(&root().join("src"));
    assert!(
        sources.len() > 20,
        "found only {} source files, the walker has gone stale, and one that finds nothing \
         agrees with any crate",
        sources.len()
    );
    let mut offenders = Vec::new();
    for path in sources {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let relative = path.strip_prefix(root()).unwrap_or(&path).to_path_buf();
        for line in swallows_a_fallible_build(&text) {
            offenders.push(format!("{}:{line}", relative.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "a fallible `build()` whose error is discarded by `unwrap_or_default()`: {offenders:?}.\n\
         `reqwest::Client::default()` is `Client::new()`, which panics, so this is not a \
         fallback, it is an unwrap the panic scanner cannot see. Carry the error to the call \
         instead: hold `Result<Client, String>` and answer with a transport error."
    );
}

/// The boundary is an attribute, not a mention of one.
#[test]
fn the_test_boundary_is_an_attribute() {
    // The ORIGINAL shape, from `src/testing.rs`: prose naming the attribute, above code.
    let prose = "//! It is `#[cfg(test)]` and never ships.
                 pub fn ships() -> u8 { 1 }
";
    assert!(
        production_part(prose).contains("pub fn ships"),
        "a comment mentioning the attribute truncated the file, every line after that          sentence would ship unscanned"
    );

    // A real test module still ends the production part.
    let real = "pub fn ships() -> u8 { 1 }
                #[cfg(test)]
                mod tests { fn t() { panic!() } }
";
    let part = production_part(real);
    assert!(
        part.contains("pub fn ships"),
        "the production half was lost"
    );
    assert!(
        !part.contains("panic!"),
        "test code is allowed to panic and must not be scanned as production"
    );

    // Indented, as it is inside an inline module.
    let indented = "pub fn ships() {}
    #[cfg(test)]
    mod tests { fn t() { panic!() } }
";
    assert!(!production_part(indented).contains("panic!"));

    // A file with no test module is production all the way down.
    let none = "pub fn ships() -> u8 { 1 }
";
    assert_eq!(production_part(none), none);
}
