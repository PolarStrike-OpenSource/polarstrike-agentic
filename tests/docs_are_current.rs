//! The documentation claims that go stale silently.
//!
//! A pre-release audit found the README announcing "Twenty-one examples" over a table of
//! eighteen, with twenty-four on disk; quoting the guarantee harness as `8/8` when it had
//! grown to eleven; `docs/workflows.md` advertising ReAct and plan-execute presets that were
//! never written; and `docs/use-cases.md` linked from two shipped documents while being
//! excluded from the published package, so a crates.io reader followed a link to nothing.
//!
//! None of that fails a build, a clippy run, or a test. Every one of them is the same defect
//! this crate exists to argue against, a document outrunning its code, sitting in the
//! crate's own front matter. So the counts are mechanised here rather than corrected once.
//!
//! These read the repository at test time, which is unusual for a unit test and deliberate:
//! the thing under test IS the repository's self-description.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Whole-word containment: does `haystack` mention `needle` as a name, not as a fragment?
///
/// A plain `contains` reports `Fence` as named by the word `TheFenceType`, and `Document`
/// would answer for a type called `Doc`. That is the same prefix collision that made
/// `impl Default for ToolRegistry` look like a `Tool` decorator missing five methods, and it
/// appeared twice in one day in gates written hours apart, the second time surfacing through
/// a negative control that quietly passed rather than through the gate itself.
///
/// So it lives here, once, rather than being remembered at each call site.
fn names(haystack: &str, needle: &str) -> bool {
    let bounded = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    haystack.match_indices(needle).any(|(at, _)| {
        bounded(haystack[..at].chars().next_back())
            && bounded(haystack[at + needle.len()..].chars().next())
    })
}

fn read(relative: &str) -> String {
    let path = root().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {relative}: {error}"))
}

/// Every example that ships, by directory name.
///
/// Each example is a folder, `examples/<name>/main.rs` plus its README and its recorded
/// output, rather than a bare `.rs` file. Cargo discovers `main.rs` inside the folder, so
/// the target names are unchanged; this walks directories rather than files because the flat
/// glob it replaced silently matched NOTHING after the restructure, which would have turned
/// every check in this file into a vacuous pass over an empty set.
fn examples_on_disk() -> BTreeSet<String> {
    let found: BTreeSet<String> = std::fs::read_dir(root().join("examples"))
        .expect("examples/ exists")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().join("main.rs").is_file())
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .collect();
    assert!(
        !found.is_empty(),
        "found no examples, this helper feeds every assertion in this file, so an empty \
         result makes all of them pass while checking nothing"
    );
    found
}

#[test]
fn every_example_is_declared_in_cargo_toml() {
    // An undeclared example inherits default features, so one needing `mcp` or `tracing`
    // breaks `cargo test --no-default-features`, the leg that proves the kernel is really
    // kernel-clean. The failure appears in an unrelated job, which is the expensive way to
    // find out.
    let manifest = read("Cargo.toml");
    let missing: Vec<String> = examples_on_disk()
        .into_iter()
        .filter(|name| !manifest.contains(&format!("name = \"{name}\"")))
        .collect();
    assert!(
        missing.is_empty(),
        "examples with no [[example]] entry in Cargo.toml: {missing:?}"
    );
}

#[test]
fn every_example_is_reachable_from_the_readme_or_the_docs() {
    // An example nobody can find is a maintenance cost with no reader. This is the check
    // that would have caught the composition example and both MCP examples being absent
    // from the README table while the prose above it counted them.
    let mut prose = read("README.md");
    for entry in std::fs::read_dir(root().join("docs")).expect("docs/ exists") {
        let path = entry.expect("readable dir entry").path();
        if path.extension().is_some_and(|ext| ext == "md") {
            prose.push_str(&std::fs::read_to_string(&path).expect("readable doc"));
        }
    }
    let unreachable: Vec<String> = examples_on_disk()
        .into_iter()
        // Whole-word, though no example name is a prefix of another today. That is a
        // property of the names, not of this check: add `mcp` beside `mcp_tools` and a
        // substring match would report the new one as documented by the old one's mention.
        .filter(|name| !names(&prose, name.as_str()))
        .collect();
    assert!(
        unreachable.is_empty(),
        "examples mentioned in no README or docs/ page: {unreachable:?}"
    );
}

/// Every `cargo run --example …` a document prints names a real example, with the features
/// that example needs.
///
/// The check above runs disk → prose: it fails when an example on disk is mentioned nowhere.
/// Nothing ran the other way. A run command is the one line in a guide a reader copies
/// verbatim, and a name in it that resolves to nothing produces `no example target named
/// ...`, the reader's first contact with the crate, on the page that was meant to be easy.
///
/// It shipped. A rename moved `examples/multi_realm_rag/`, its `[[example]]` entry, its
/// source and its type, and left that folder's own README telling the reader to run the old
/// name and read a type that no longer existed. The prose gate could not see it: it only
/// asks whether each name on disk appears *somewhere*, and the folder READMEs were not even
/// in the corpus it reads. Both stale references sat one directory from the file that
/// disproved them.
///
/// The features half is the same defect one step later. A command naming a real example
/// while omitting a `required-features` entry fails just as flatly, and more confusingly,
/// cargo reports a target filtered out, not a feature missing. Default features count, and
/// feature dependencies expand, so `--features mcp` satisfies an example needing `client`
/// exactly as cargo would.
///
/// `CHANGELOG.md` is deliberately outside the corpus: it records what the names *were*, so a
/// name in it that no longer resolves is the file doing its job.
#[test]
fn every_documented_run_command_names_an_example_that_exists_with_its_features() {
    let manifest = read("Cargo.toml");

    // name -> required-features, straight from the manifest so this cannot disagree with it.
    let mut declared: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for block in manifest.split("[[example]]").skip(1) {
        let block = block.split("\n[").next().unwrap_or(block);
        let Some(name) = block
            .split_once("name = \"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(name, _)| name.to_string())
        else {
            continue;
        };
        let features: BTreeSet<String> = block
            .split_once("required-features = [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(list, _)| {
                list.split(',')
                    .filter_map(|item| {
                        let item = item.trim().trim_matches('"').trim();
                        (!item.is_empty()).then(|| item.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        declared.insert(name, features);
    }
    assert!(
        declared.len() > 20,
        "only {} [[example]] entries parsed out of Cargo.toml, so it is this parse that broke",
        declared.len()
    );

    // feature -> what it turns on, so `mcp` implies `client` here as it does in cargo.
    //
    // This test also runs inside the packaged crate, where cargo has rewritten the manifest:
    // tables are reordered, so `[features]` is followed by `[lib]` rather than
    // `[dependencies]`, and any list longer than one item is spread one item per line. Both
    // shapes are read here. A line-by-line parse found no default set in the package and
    // failed the release verification.
    let mut implies: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let features_table = manifest
        .split_once("\n[features]")
        .map(|(_, rest)| rest.split("\n[").next().unwrap_or(rest))
        .expect("Cargo.toml declares a [features] table");
    let entries: String = features_table
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join(" ");
    // A feature list holds names only, never a `]`, so each `]` closes exactly one entry.
    for entry in entries.split(']') {
        let Some((name, rest)) = entry.split_once('=') else {
            continue;
        };
        let Some((_, items)) = rest.split_once('[') else {
            continue;
        };
        let list: BTreeSet<String> = items
            .split(',')
            .filter_map(|item| {
                let item = item.trim().trim_matches('"').trim();
                (!item.is_empty() && !item.starts_with("dep:")).then(|| item.to_string())
            })
            .collect();
        implies.insert(name.trim().to_string(), list);
    }
    let default_features: BTreeSet<String> = implies.get("default").cloned().unwrap_or_default();
    assert!(
        !default_features.is_empty(),
        "the [features] parse found no default feature set, so it is this parse that broke"
    );

    fn expand(
        seed: &BTreeSet<String>,
        implies: &BTreeMap<String, BTreeSet<String>>,
    ) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = BTreeSet::new();
        let mut queue: Vec<String> = seed.iter().cloned().collect();
        while let Some(feature) = queue.pop() {
            if !out.insert(feature.clone()) {
                continue;
            }
            if let Some(more) = implies.get(&feature) {
                queue.extend(more.iter().cloned());
            }
        }
        out
    }

    // README.md, STABILITY.md, every docs/ page, and every example folder's own README, the
    // last of which no other check in this file reads, and where this defect shipped.
    let mut pages: Vec<(String, String)> = vec![
        ("README.md".to_string(), read("README.md")),
        ("STABILITY.md".to_string(), read("STABILITY.md")),
    ];
    for dir in ["docs", "examples"] {
        let mut stack = vec![root().join(dir)];
        while let Some(current) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&current) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "md") {
                    let shown = path
                        .strip_prefix(root())
                        .unwrap_or(&path)
                        .display()
                        .to_string();
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        pages.push((shown, text));
                    }
                }
            }
        }
    }

    let mut unknown: Vec<String> = Vec::new();
    let mut underfeatured: Vec<String> = Vec::new();
    let mut commands = 0usize;

    for (shown, text) in &pages {
        for (number, line) in text.lines().enumerate() {
            if !line.contains("--example") {
                continue;
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let Some(at) = tokens.iter().position(|token| *token == "--example") else {
                continue;
            };
            let Some(raw) = tokens.get(at + 1) else {
                continue;
            };
            // `cargo run --example <name>` is the shape of a command, not a command.
            if raw.starts_with('<') || raw.starts_with("`<") {
                continue;
            }
            let name = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
            if name.is_empty() {
                continue;
            }
            commands += 1;
            let Some(required) = declared.get(name) else {
                unknown.push(format!("{shown}:{}: --example {name}", number + 1));
                continue;
            };

            let mut seed: BTreeSet<String> = BTreeSet::new();
            if !line.contains("--no-default-features") {
                seed.extend(default_features.iter().cloned());
            }
            if line.contains("--all-features") {
                seed.extend(implies.keys().filter(|key| *key != "default").cloned());
            }
            let mut rest = line;
            while let Some((_, after)) = rest.split_once("--features") {
                let after = after.trim_start();
                let list = match after.strip_prefix('"') {
                    Some(quoted) => quoted.split('"').next().unwrap_or(""),
                    None => after.split_whitespace().next().unwrap_or(""),
                };
                seed.extend(
                    list.split([',', ' '])
                        .map(str::trim)
                        .filter(|item| !item.is_empty())
                        .map(str::to_string),
                );
                rest = after;
            }
            let enabled = expand(&seed, &implies);
            let missing: Vec<&String> = required.difference(&enabled).collect();
            if !missing.is_empty() {
                underfeatured.push(format!(
                    "{shown}:{}: --example {name} needs {missing:?}, the command enables {enabled:?}",
                    number + 1
                ));
            }
        }
    }

    // A doc scan that finds no commands cannot fail, and looks exactly like a repository
    // whose every command is correct.
    assert!(
        commands >= 20,
        "only {commands} run commands were found across {} pages, so it is the scan that \
         broke rather than the documentation that shrank",
        pages.len()
    );

    assert!(
        unknown.is_empty(),
        "these documents tell a reader to run an example that does not exist, the command \
         they copy answers `no example target named ...`: {unknown:?}"
    );
    assert!(
        underfeatured.is_empty(),
        "these run commands name a real example without the features it requires, so cargo \
         filters the target out and builds nothing: {underfeatured:?}"
    );
}

/// The README's live-validation table says exactly what the live examples check.
///
/// That table is the crate's headline evidence that an offline suite is a deliberate choice
/// rather than a limit, six rows claiming a real model was driven through a real wire. It is
/// also the one table in the repository that **nothing** could contradict: no offline check
/// has a model server, so `check-examples.py` and both example counters name `live_validation` and `live_advanced`
/// only to exclude them. Three exclusions, no inclusion anywhere.
///
/// So a section deleted from an example leaves its claim standing, a section added leaves the
/// table short, and swapping a model leaves the README naming one the code no longer runs. A
/// reader has no way to tell, and the rows read exactly as well either way. This is the defect
/// this file exists for, sitting on the crate's most load-bearing paragraph.
///
/// Checked without a model server, because the correspondence is between two files: one row
/// per numbered section the examples print, and every model those examples actually name
/// present in the table. Running them is still the reader's job, and the README still says how.
#[test]
fn the_readme_live_table_matches_what_the_live_examples_check() {
    const LIVE: [&str; 2] = ["live_validation", "live_advanced"];

    // A numbered section header, as both examples print them: `== 1. Title ==`.
    let mut sections = 0usize;
    let mut models: BTreeSet<String> = BTreeSet::new();
    for example in LIVE {
        let source = std::fs::read_to_string(root().join("examples").join(example).join("main.rs"))
            .expect("a live example has a main.rs");
        for line in source.lines() {
            if line.contains("println!") && line.contains("== ") && line.contains(". ") {
                sections += 1;
            }
            // The two shapes a model name is written in here: a `*_MODEL` constant, and a
            // literal handed straight to `ChatParams::new`.
            if let Some(rest) = line.split_once("_MODEL: &str = \"").map(|(_, rest)| rest)
                && let Some((value, _)) = rest.split_once('"')
            {
                models.insert(value.to_string());
            }
            if let Some(rest) = line.split_once("ChatParams::new(\"").map(|(_, rest)| rest)
                && let Some((value, _)) = rest.split_once('"')
            {
                models.insert(value.to_string());
            }
        }
    }
    assert!(
        sections >= 4 && models.len() >= 3,
        "the example scan found {sections} sections and {models:?} models. It is the scan \
         that broke, not the examples that shrank"
    );

    // The table under the live-validation heading: every `|` row after the header separator.
    let readme = read("README.md");
    let (_, after) = readme
        .split_once("| Validated live against | Result |")
        .expect("the README carries the live-validation table under that exact header");
    // `after` begins mid-line, so the first item is the header's own remainder. Skip that
    // and the `|---|---|` rule by SHAPE rather than by a count: an off-by-one here reads as
    // a real drift and sent this check into a false failure on its first run.
    let rows = after
        .lines()
        .skip_while(|line| {
            let line = line.trim();
            line.is_empty() || line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
        })
        .take_while(|line| line.trim_start().starts_with('|'))
        .count();

    assert_eq!(
        rows, sections,
        "the README claims {rows} live validations and the examples run {sections}. A row \
         with no section is a claim nothing produces; a section with no row is a validation \
         nobody is told about, and no offline check can see either, because none has a \
         model server"
    );

    let unnamed: Vec<&String> = models
        .iter()
        .filter(|model| !after.contains(model.as_str()))
        .collect();
    assert!(
        unnamed.is_empty(),
        "the live examples drive these models and the table names none of them: {unnamed:?}. \
         A table naming a model the code stopped using reads as evidence and is not"
    );
}

#[test]
fn the_readme_does_not_undercount_the_examples() {
    // The README states a number in prose. Prose does not recompile, so it is pinned here.
    // Written as an exact expectation rather than a regex over English: when the count
    // changes, the fix is to say the new number, and the test names it.
    let readme = read("README.md");
    let count = examples_on_disk().len();
    // Two numbers, and until now only the first was pinned. The README also states how many
    // run offline, which is the one a reader acts on -- it is the promise that
    // `check-examples.py` checks the claims below it. Adding one offline example left that sentence saying twenty-three
    // while twenty-four ran, and nothing objected.
    const LIVE_ONLY: [&str; 2] = ["live_validation", "live_advanced"];
    let offline = examples_on_disk()
        .iter()
        .filter(|name| !LIVE_ONLY.contains(&name.as_str()))
        .count();
    let offline_spelled = match offline {
        23 => "Twenty-three",
        24 => "Twenty-four",
        25 => "Twenty-five",
        n => panic!(
            "there are now {n} offline examples; update the README's stated count and this              mapping together"
        ),
    };
    assert!(
        readme.contains(&format!("{offline_spelled} need no API key")),
        "the README must say {offline_spelled:?} examples need no API key -- {offline} run          offline out of {count}"
    );

    let spelled = match count {
        25 => "Twenty-five",
        26 => "Twenty-six",
        n => panic!(
            "there are now {n} examples; update the README's stated count and this mapping \
             together, that pairing is the point of this test"
        ),
    };
    assert!(
        readme.contains(&format!("{spelled} examples")),
        "the README must state the real example count ({count}, i.e. \"{spelled} examples\")"
    );
}

#[test]
fn check_examples_counts_the_asserting_examples_correctly() {
    // `scripts/check-examples.py` opens by justifying itself: N of the examples assert their
    // own claims, the rest only print, so running them proves they do not crash and nothing
    // more. That argument is the reason the recorded-output gate exists, and its numbers were
    // wrong, it said eleven and thirteen against ten and fourteen.
    //
    // Not drift: checked against the commit that introduced the sentence, where the count was
    // already ten. It was never true. Which is the harder kind to notice, because there is no
    // moment where it changed.
    const WORDS: [&str; 29] = [
        "Zero",
        "One",
        "Two",
        "Three",
        "Four",
        "Five",
        "Six",
        "Seven",
        "Eight",
        "Nine",
        "Ten",
        "Eleven",
        "Twelve",
        "Thirteen",
        "Fourteen",
        "Fifteen",
        "Sixteen",
        "Seventeen",
        "Eighteen",
        "Nineteen",
        "Twenty",
        "Twenty-one",
        "Twenty-two",
        "Twenty-three",
        "Twenty-four",
        "Twenty-five",
        "Twenty-six",
        "Twenty-seven",
        "Twenty-eight",
    ];
    let mut asserting = 0;
    let mut printing = 0;
    for name in examples_on_disk() {
        let main = std::fs::read_to_string(root().join("examples").join(&name).join("main.rs"))
            .expect("every example has a main.rs");
        // Any assert form, counted per example rather than per occurrence.
        if main.contains("assert!(") || main.contains("assert_eq!(") || main.contains("assert_ne!(")
        {
            asserting += 1;
        } else {
            printing += 1;
        }
    }
    assert!(
        asserting > 0 && printing > 0,
        "counted nothing, this test has gone stale"
    );

    let script = read("scripts/check-examples.py");
    // The TOTAL is derived too. It was written into the format string as "twenty-five" while
    // the two halves were computed, so adding one example demanded a sentence that does not
    // add up, "Eleven of the twenty-five ... Fifteen only print". A gate that pins two of
    // three numbers and hard-codes the third asks for arithmetic nobody can satisfy.
    let expected = format!(
        "{} of the {} examples assert their own claims. {} only print.",
        WORDS[asserting],
        WORDS[asserting + printing].to_lowercase(),
        WORDS[printing],
    );
    assert!(
        script.contains(&expected),
        "scripts/check-examples.py must say {expected:?}, {asserting} examples assert and \
         {printing} only print"
    );
}

#[test]
fn the_readme_quotes_the_real_number_of_proven_guarantees() {
    // The README shows sample output from `scripts/prove-guarantees.py`. It said 8/8 while
    // the script defined eleven baits, a number a reader has no way to check and every
    // reason to trust.
    let script = read("scripts/prove-guarantees.py");
    let baits = script.matches("        name=").count();
    assert!(baits > 0, "could not count baits, this test has gone stale");
    let readme = read("README.md");
    assert!(
        readme.contains(&format!("{baits}/{baits} guarantees proven enforced")),
        "the README quotes a guarantee count that no longer matches the {baits} baits in \
         scripts/prove-guarantees.py"
    );
}

/// Every `Type::method` pair in `text`, generic arguments discarded.
///
/// `cargo public-api` writes `TypedTool<I>::derived`, and the docs write
/// `TypedTool::derived`; a matcher that misses that difference reports a real method as
/// missing, which is how the first draft of this produced three findings that were all its
/// own fault.
fn type_method_pairs(text: &str) -> BTreeSet<(String, String)> {
    let bytes = text.as_bytes();
    let mut pairs = BTreeSet::new();
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find("::") {
        let at = cursor + offset;
        cursor = at + 2;

        let method: String = text[at + 2..]
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
            .collect();
        if method.is_empty() {
            continue;
        }

        // Step over a generic argument list so `Foo<Bar<T>>::baz` yields `Foo`.
        let mut end = at;
        if end > 0 && bytes[end - 1] == b'>' {
            let mut depth = 0usize;
            while end > 0 {
                end -= 1;
                match bytes[end] {
                    b'>' => depth += 1,
                    b'<' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        let name: String = text[..end]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            pairs.insert((name, method));
        }
    }
    pairs
}

/// The body of every ```` ```rust ```` fence in a markdown document.
fn rust_blocks(markdown: &str) -> String {
    let mut inside = false;
    let mut body = String::new();
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            inside = !inside && line.trim_start().starts_with("```rust");
            continue;
        }
        if inside {
            body.push_str(line);
            body.push('\n');
        }
    }
    body
}

#[test]
fn every_file_the_tests_read_is_actually_packaged() {
    // `tests/**` is in the crate's `include`, so the published .crate carries this file and
    // a consumer's `cargo test` runs it. Every repository file these tests read therefore has
    // to ship too, and one did not: adding the `api/public-api.txt` check above made the
    // PACKAGED crate fail its own suite with "read api/public-api.txt: cannot find the file",
    // while every local run stayed green. `cargo package --list` was already a gate and could
    // not catch it, because it never unpacks the result and runs it.
    //
    // What made it easy to miss: `api/README.md` WAS being packaged, so the directory looked
    // present. It arrives via the bare `README.md` entry, which cargo matches at any depth.
    let manifest = read("Cargo.toml");
    let include = manifest
        .split_once("include = [")
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(list, _)| list.to_string())
        .expect("Cargo.toml has an `include` list");
    let patterns: Vec<String> = include
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"'))
        .filter_map(|line| line.split('"').next())
        .map(str::to_string)
        .collect();
    assert!(
        patterns.len() > 5,
        "parsed {} include patterns, the parser has gone stale",
        patterns.len()
    );

    // Every literal handed to this file's `read()` helper.
    let mut wanted = BTreeSet::new();
    for path in walk(&root().join("tests")) {
        let source = std::fs::read_to_string(&path).expect("readable test");
        for (index, _) in source.match_indices("read(\"") {
            let rest = &source[index + 6..];
            if let Some(literal) = rest.split('"').next() {
                wanted.insert(literal.to_string());
            }
        }
    }
    assert!(
        wanted.len() > 3,
        "found {} read() literals, the scanner has gone stale",
        wanted.len()
    );

    // Cargo ships these regardless of `include`, visible in `cargo package --list` next to
    // Cargo.toml.orig and .cargo_vcs_info.json. Listing them in `include` would be noise.
    const ALWAYS_PACKAGED: &[&str] = &["Cargo.toml", "Cargo.lock"];

    let unpackaged: Vec<&String> = wanted
        .iter()
        .filter(|target| !ALWAYS_PACKAGED.contains(&target.as_str()))
        .filter(|target| {
            !patterns
                .iter()
                .any(|pattern| match pattern.strip_suffix("/**") {
                    // `docs/**` covers `docs/anything`.
                    Some(directory) => target.starts_with(&format!("{directory}/")),
                    // A bare name matches at any depth; anything else is an exact path.
                    None => {
                        pattern == *target || (!pattern.contains('/') && target.ends_with(pattern))
                    }
                })
        })
        .collect();

    assert!(
        unpackaged.is_empty(),
        "these tests read files that the crate's `include` does not package: {unpackaged:?}, \
         the published crate ships tests/**, so its `cargo test` would fail on a file that is \
         not there"
    );
}

#[test]
fn a_compiled_sample_is_self_contained_and_no_sample_hides_lines() {
    // Why the samples in `docs/` are `rust,ignore`, recorded as a rule rather than left
    // looking like an omission somebody should fix.
    //
    // These files are read on GitHub AND shipped in the crate. Rustdoc hides doctest setup
    // behind a leading `# `, but GitHub renders a fenced block verbatim, so a hidden line is
    // visible clutter to most of the people reading it. The alternative, making every
    // fragment a complete program, triples the length of a five-line illustration and
    // buries the thing it is illustrating.
    //
    // So the rule the repository actually follows, and now keeps: a block is compiled if and
    // only if it is self-contained. Today that is exactly one block (the README quickstart,
    // `rust,no_run` with a real `fn main`), and twenty-four fragments marked `ignore` whose
    // API paths are checked by the test below instead.
    let mut sources = vec![("README.md".to_string(), read("README.md"))];
    for entry in std::fs::read_dir(root().join("docs")).expect("docs/ exists") {
        let path = entry.expect("readable dir entry").path();
        if path.extension().is_some_and(|ext| ext == "md") {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            sources.push((name, std::fs::read_to_string(&path).expect("readable doc")));
        }
    }

    let mut blocks = 0;
    let mut hides_lines = Vec::new();
    let mut compiled_but_fragmentary = Vec::new();
    for (name, body) in &sources {
        let mut fence: Option<String> = None;
        let mut current = String::new();
        for line in body.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") {
                if let Some(tag) = fence.take() {
                    blocks += 1;
                    if current.lines().any(|l| l.trim_start().starts_with("# ")) {
                        hides_lines.push(format!("{name} ({tag})"));
                    }
                    if !tag.contains("ignore") && !current.contains("fn main") {
                        compiled_but_fragmentary.push(format!("{name} ({tag})"));
                    }
                    current.clear();
                } else if trimmed.starts_with("```rust") {
                    fence = Some(trimmed.trim_start_matches("```").to_string());
                }
                continue;
            }
            if fence.is_some() {
                current.push_str(line);
                current.push('\n');
            }
        }
    }

    assert!(
        blocks > 20,
        "found only {blocks} rust blocks, the scanner has gone stale"
    );
    assert!(
        hides_lines.is_empty(),
        "these shipped documents hide doctest lines behind `# `, which GitHub renders \
         literally to every reader: {hides_lines:?}"
    );
    assert!(
        compiled_but_fragmentary.is_empty(),
        "these blocks are compiled but are not self-contained, so they only build by \
         accident or will need hidden setup lines: {compiled_but_fragmentary:?}"
    );
}

#[test]
fn no_doc_sample_names_an_api_that_does_not_exist() {
    // Twenty-four of the twenty-five Rust samples across README.md and docs/ are
    // `rust,ignore`, and only README.md is pulled into rustdoc at all (src/lib.rs). So the
    // samples a reader copies are the one part of this repository that cannot fail when the
    // API moves underneath them, in a crate whose entire argument is that a document
    // outrunning its code is the defect.
    //
    // Compiling them is the real fix and a much larger change; this is the proportionate one.
    // `api/public-api.txt` is the baseline the release checks maintain, so every `Type::method` a
    // sample names can be required to exist in it. That catches the rot that actually
    // happens, a rename or a removal leaving the docs pointing at nothing, and explicitly
    // does NOT check signatures, argument counts, or that a sample would compile.
    let exposed = type_method_pairs(&read("api/public-api.txt"));
    assert!(
        exposed.len() > 100,
        "parsed only {} pairs from api/public-api.txt, the matcher has gone stale, and a \
         matcher that finds nothing passes this test while checking nothing",
        exposed.len()
    );
    let known_types: BTreeSet<&String> = exposed.iter().map(|(name, _)| name).collect();

    let mut prose = read("README.md");
    for entry in std::fs::read_dir(root().join("docs")).expect("docs/ exists") {
        let path = entry.expect("readable dir entry").path();
        if path.extension().is_some_and(|ext| ext == "md") {
            prose.push_str(&std::fs::read_to_string(&path).expect("readable doc"));
        }
    }
    // The per-example READMEs too, 24 more shipped documents naming API paths, and the
    // ones a reader is most likely to copy from, since each sits beside runnable code. They
    // were outside this check only because it was written before the examples became
    // folders. 55 pairs across them, all resolving when this was extended.
    for name in examples_on_disk() {
        let readme = root().join("examples").join(&name).join("README.md");
        prose.push_str(&std::fs::read_to_string(&readme).expect("every example has a README"));
    }

    let dangling: Vec<String> = type_method_pairs(&rust_blocks(&prose))
        .into_iter()
        // A type the crate does not export is someone else's, `Arc`, `String`,
        // `serde_json::Value`. Only paths into THIS crate's surface are checkable here.
        .filter(|(name, _)| known_types.contains(name))
        .filter(|pair| !exposed.contains(pair))
        .map(|(name, method)| format!("{name}::{method}"))
        .collect();

    assert!(
        dangling.is_empty(),
        "documentation samples name API paths that are not in api/public-api.txt: {dangling:?} \
, either the docs are stale, or the baseline is and needs regenerating"
    );
}

#[test]
fn no_changelog_placeholder_is_stranded_without_its_heading() {
    // A `Nothing yet.` is the body of an empty section, so it means something only directly
    // under that section's heading. One was sitting forty lines into the 0.2.0 notes, after
    // a paragraph about paths and before `### Security`, left behind when the heading above
    // it was removed and the body was not. It renders as a bare sentence flatly contradicting
    // the entries around it, in a file whose one job is saying what changed.
    let changelog = read("CHANGELOG.md");
    let lines: Vec<&str> = changelog.lines().collect();
    let stranded: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim() == "Nothing yet.")
        .filter(|(index, _)| {
            // Walk back past blanks: the nearest non-blank line must be the heading it belongs to.
            !lines[..*index]
                .iter()
                .rev()
                .find(|previous| !previous.trim().is_empty())
                .is_some_and(|previous| previous.starts_with('#'))
        })
        .map(|(index, _)| index + 1)
        .collect();

    assert!(
        stranded.is_empty(),
        "CHANGELOG.md line(s) {stranded:?} say `Nothing yet.` with no heading above them, \
         either the heading was deleted and its body left behind, or the placeholder outlived \
         the entries that replaced it"
    );
}

#[test]
fn the_readme_does_not_undercount_the_test_suite() {
    // The README printed `cargo test --all-features   # 554 tests` next to an invitation to
    // run it, while the suite had grown to 607, a number the reader checks by doing the one
    // thing the line tells them to do, and the first thing they learn is that the document
    // is behind.
    //
    // An exact count cannot be made statically: `cargo` reports attribute tests plus
    // doctests, and only the first is countable here. But the gap has a direction, doctests
    // only ADD, so the quoted figure must be at least the attribute count. That is enough
    // to catch the failure that actually happens: tests get added, the README does not move.
    let counted: usize = ["src", "tests"]
        .iter()
        .flat_map(|dir| walk(&root().join(dir)))
        .map(|path| {
            std::fs::read_to_string(&path)
                .unwrap_or_default()
                .lines()
                .filter(|line| {
                    let line = line.trim_start();
                    line.starts_with("#[test]") || line.starts_with("#[tokio::test")
                })
                .count()
        })
        .sum();
    assert!(counted > 0, "counted no tests, this test has gone stale");

    let readme = read("README.md");
    let quoted = readme
        .split_once("cargo test --all-features")
        .and_then(|(_, rest)| rest.split_once(" tests"))
        .and_then(|(between, _)| {
            let digits: String = between
                .chars()
                .rev()
                .take_while(char::is_ascii_digit)
                .collect();
            digits
                .chars()
                .rev()
                .collect::<String>()
                .parse::<usize>()
                .ok()
        })
        .expect("the README no longer quotes a test count next to `cargo test --all-features`");

    assert!(
        quoted >= counted,
        "the README says `{quoted} tests` but {counted} #[test] attributes exist in src/ and \
         tests/ before doctests are counted, run `cargo test --all-features` and quote what \
         it prints"
    );

    // The README states the count TWICE: beside the command, and beside the coverage figure.
    // Only one of them was re-measured last time, and nothing objected, the same shape as a
    // gate that pins two numbers of three. Two numbers that must agree, and do not, are worse
    // than one stale number, because a reader has no way to tell which is current.
    let beside_coverage: usize = readme
        .split_once("% lines across ")
        .and_then(|(_, rest)| rest.split_once(" tests"))
        .and_then(|(digits, _)| digits.parse().ok())
        .expect("the README quotes a test count beside its coverage figure");
    assert_eq!(
        beside_coverage, quoted,
        "the README quotes {quoted} tests beside the command and {beside_coverage} beside the \
         coverage figure. Both describe the same suite"
    );
}

#[test]
fn no_packaged_document_links_to_an_unpackaged_one() {
    // `docs/use-cases.md` was linked from two shipped documents and excluded from the
    // package, so on crates.io and docs.rs those links led nowhere. The manifest ships docs
    // file-by-file on purpose, an internal working document must not ride along, which
    // makes exactly this mistake easy.
    let manifest = read("Cargo.toml");
    let packaged = |name: &str| manifest.contains(&format!("\"docs/{name}\""));

    let mut broken = Vec::new();
    for entry in std::fs::read_dir(root().join("docs")).expect("docs/ exists") {
        let path = entry.expect("readable dir entry").path();
        let Some(from) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if path.extension().is_none_or(|ext| ext != "md") || !packaged(from) {
            continue; // only PACKAGED docs make a promise to a crates.io reader
        }
        let body = std::fs::read_to_string(&path).expect("readable doc");
        for target in sibling_links(&body) {
            if root().join("docs").join(&target).exists() && !packaged(&target) {
                broken.push(format!("{from} -> {target}"));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "packaged docs linking to unpackaged siblings (add them to Cargo.toml `include`, or \
         stop linking them): {broken:?}"
    );
}

/// Markdown links to a sibling `.md` file in the same directory.
///
/// Deliberately simple: it looks for `](name.md` and takes the file name. Anything with a
/// path separator or a URL scheme is somebody else's problem and is skipped, which keeps this
/// helper from becoming a markdown parser.
fn sibling_links(body: &str) -> Vec<String> {
    body.match_indices("](")
        .filter_map(|(at, _)| {
            let rest = &body[at + 2..];
            let end = rest.find(')')?;
            let target = rest[..end].split('#').next()?.trim();
            let is_sibling = target.ends_with(".md")
                && !target.contains('/')
                && !target.contains(':')
                && Path::new(target).file_name().is_some();
            is_sibling.then(|| target.to_string())
        })
        .collect()
}

#[test]
fn every_example_folder_carries_its_readme_and_recorded_output() {
    // The folder layout only pays for itself if the folders are actually populated. A README
    // is the example's explanation, the `//!` header is deliberately just a pointer at it, so
    // a missing README means the explanation exists nowhere at all.
    //
    // `expected-output.txt` is what gives the print-only examples any drift detection, so a
    // missing one is a silently unprotected example rather than a cosmetic gap. The two live
    // examples need a model endpoint and are never run offline, so they have nothing to record.
    const LIVE_ONLY: [&str; 2] = ["live_validation", "live_advanced"];

    let mut missing = Vec::new();
    for name in examples_on_disk() {
        let folder = root().join("examples").join(&name);
        if !folder.join("README.md").is_file() {
            missing.push(format!("{name}/README.md"));
        }
        if !LIVE_ONLY.contains(&name.as_str()) && !folder.join("expected-output.txt").is_file() {
            missing.push(format!("{name}/expected-output.txt"));
        }
    }
    assert!(
        missing.is_empty(),
        "example folders missing required files (record output with          `python scripts/check-examples.py --update`): {missing:?}"
    );
}

#[test]
fn no_example_header_duplicates_its_readme() {
    // One home per fact. The `//!` header carries a one-paragraph summary and a pointer; the
    // README carries the explanation. If a header grows back into a second copy of the prose,
    // the two drift, and drifting documentation is the defect this crate exists to argue
    // against. Twenty lines is generous for a summary plus a pointer and far short of the
    // forty-to-eighty-line headers these examples used to carry.
    let mut bloated = Vec::new();
    for name in examples_on_disk() {
        let source = std::fs::read_to_string(root().join("examples").join(&name).join("main.rs"))
            .expect("every example has a main.rs");
        let header = source
            .lines()
            .take_while(|line| line.starts_with("//!"))
            .count();
        if header > 20 {
            bloated.push(format!("{name} ({header} lines)"));
        }
    }
    assert!(
        bloated.is_empty(),
        "example headers long enough to be a second copy of the README: {bloated:?}"
    );
}

#[test]
fn no_recorded_output_is_mojibake() {
    // A recording made on Windows by a script that decoded stdout with the platform locale
    // came back double-encoded: the em dash an example correctly emits as UTF-8 `e2 80 94`
    // was stored as `c3 a2 e2 82 ac ...`. Fourteen of the twenty-two recordings were corrupt.
    //
    // The reason it survived review is the reason it is worth a test: the recordings were
    // corrupt but SELF-CONSISTENT. Re-running reproduced the same wrong decode, so the check
    // passed every time locally. It would have failed on the first Linux run instead,
    // where the locale is UTF-8 and the correct bytes would not have matched.
    //
    // `Ã¢`, `Ã©`, `â€` and friends are the signature of UTF-8 read as cp1252 and re-encoded.
    // None of these examples has any reason to print them.
    const MOJIBAKE: [&str; 4] = ["â€", "Ã¢", "Ã©", "Â "];

    let mut corrupt = Vec::new();
    for name in examples_on_disk() {
        let recording = root()
            .join("examples")
            .join(&name)
            .join("expected-output.txt");
        let Ok(body) = std::fs::read_to_string(&recording) else {
            continue; // the live-only examples have no recording; another test covers that
        };
        for marker in MOJIBAKE {
            if body.contains(marker) {
                corrupt.push(format!("{name} (contains {marker:?})"));
                break;
            }
        }
    }
    assert!(
        corrupt.is_empty(),
        "recorded output that is double-encoded, re-record with          `python scripts/check-examples.py --update`: {corrupt:?}"
    );
}

#[test]
fn the_cookbook_links_every_example_and_links_nothing_missing() {
    // docs/cookbook.md is the map: it is the only page that can tell a reader WHICH example
    // to open, because a per-example README does not know the others exist. A map missing a
    // destination is worse than no map, the example is unreachable for anyone browsing
    // docs/ rather than the filesystem.
    //
    // It used to carry the explanations too, for ten of the twenty-four, each a shorter
    // paraphrase of that example's own header. Those moved next to the code; this checks the
    // remaining job is done completely.
    let cookbook = read("docs/cookbook.md");
    let mut unlinked = Vec::new();
    for name in examples_on_disk() {
        let link = format!("../examples/{name}/README.md");
        if !cookbook.contains(&link) {
            unlinked.push(name);
        }
    }
    assert!(
        unlinked.is_empty(),
        "examples not linked from docs/cookbook.md: {unlinked:?}"
    );

    // ...and every link it does carry must resolve, so a renamed example cannot leave a
    // dangling row behind.
    let mut dangling = Vec::new();
    let mut rest = cookbook.as_str();
    while let Some(at) = rest.find("../examples/") {
        rest = &rest[at + "../examples/".len()..];
        let Some(end) = rest.find("/README.md") else {
            break;
        };
        let name = &rest[..end];
        if !root()
            .join("examples")
            .join(name)
            .join("README.md")
            .is_file()
        {
            dangling.push(name.to_string());
        }
    }
    assert!(
        dangling.is_empty(),
        "docs/cookbook.md links examples that do not exist: {dangling:?}"
    );
}

#[test]
fn nothing_calls_repair_prompt_for_and_six_documents_say_so() {
    // Six documents now assert a fact about the code: that `Protocol::repair_prompt_for`,
    // which splices a `FinishSpec`'s rejection reason into the repair instruction, has no
    // caller in the crate, so a run driven by `Runner` never tells the model which contract
    // term it violated.
    //
    // That fact is exactly the kind that stops being true quietly. It got into those six
    // documents in the first place as ONE sentence written once and copied outward, into a
    // trait doc, a module comment, a getting-started chapter, a code sample, an example
    // README and a changelog entry, each copy reading as authoritative, none re-checked
    // against `repair_or_stop` for two releases.
    //
    // So the claim is pinned here rather than trusted. Wiring the method up is a legitimate
    // change; shipping it while six documents still say the opposite is not.
    let mut callers = Vec::new();
    for entry in walk(&root().join("src")) {
        let body = std::fs::read_to_string(&entry).expect("readable source");
        // Everything from the test module down is allowed to call it. That is where its
        // only current callers live, and they are what keep it working.
        let production = match body.find(
            "
mod tests",
        ) {
            Some(at) => &body[..at],
            None => &body[..],
        };
        for (number, line) in production.lines().enumerate() {
            let trimmed = line.trim_start();
            let is_definition = trimmed.starts_with("fn repair_prompt_for");
            let is_prose = trimmed.starts_with("//") || trimmed.starts_with("///");
            if line.contains("repair_prompt_for") && !is_definition && !is_prose {
                callers.push(format!(
                    "{}:{}",
                    entry.strip_prefix(root()).unwrap_or(&entry).display(),
                    number + 1
                ));
            }
        }
    }
    assert!(
        callers.is_empty(),
        "`repair_prompt_for` now has a caller ({callers:?}). That may well be the right          change, it gives the model the term it violated, but six documents currently say          nothing calls it, and one of them warns that splicing puts model-derived text into          a TRUSTED, unfenced message. Update them, and bound what gets spliced, before          deleting this test."
    );
}

/// Every `.rs` file under `dir`, recursively.
fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
    found
}

// ---------------------------------------------------------------------------------------
// Reachability
// ---------------------------------------------------------------------------------------

/// The settings declared inside an inherent `impl <ty>` in `file`, by bare name.
///
/// `with_recorder` and `for_caller` both come back as `recorder` and `caller`: the crate uses
/// both prefixes, `with_` for a value the type stores, `for_` for an identity it acts under,
/// and a reachability question is about the *setting*, not about which verb the author chose.
/// Comparing full method names made `SubgraphNode::for_caller` read as not covering
/// `GraphRunner::with_caller`, which it plainly does.
///
/// A brace-counting scan rather than a parse: it needs to know which `impl` block a method
/// sits in, and matching `pub fn with_` anywhere in the file would pick up builders belonging
/// to `ChatReply` or `Bounds` and demand the wrappers expose them.
///
/// The header may span lines, `impl<S, Spec> AgenticNode<S, Spec>` followed by a `where`
/// clause is the common shape here, and an earlier version of this scan required the header
/// line to END with `{`. It therefore saw none of `AgenticNode`'s builders and reported them
/// Whether a line declares a `pub` item, and not a `pub(crate)`/`pub(super)` one.
///
/// `pub(crate)` is visible to this crate's own tests, which is exactly why a scanner has to
/// ask: a rule about what a consumer can reach must not count a setter no consumer can call.
fn is_public(line: &str) -> bool {
    let trimmed = line.trim_start();
    // Only `pub `. `pub const ` and `pub async ` already start with it, and `pub(crate)`
    // does not -- the parenthesis is what separates them.
    trimmed.starts_with("pub ")
}

/// The name a line declares, if the line declares a function.
///
/// Rust puts several qualifiers in front of `fn`, `pub`, `pub(crate)`, `const`, `async`,
/// `unsafe`, `default`, and every scanner in this file used to strip its own subset.
/// `settings_on` stripped `pub ` and `async `, so `pub const fn with_max_super_steps` was
/// invisible to it: six of `GraphBounds`'s seven ceilings were never read by the reachability
/// gate at all. Nothing failed, because `SubgraphNode` exempts all seven, so the exemption
/// list was covering for a scan that could not see what it exempted, and the day a
/// `pub const fn with_*` lands on `SessionConfig` or `Runner` the gate would simply stop
/// covering it, silently.
///
/// One home, so the next qualifier is handled once rather than in four places that agree by
/// accident.
fn declared_fn_name(line: &str) -> Option<&str> {
    const QUALIFIERS: &[&str] = &[
        "pub(crate) ",
        "pub(super) ",
        "pub ",
        "default ",
        "const ",
        "async ",
        "unsafe ",
    ];
    let mut rest = line.trim_start();
    // Looped rather than sequenced: the qualifiers have a fixed order in the grammar but
    // several orders in practice (`pub const fn`, `pub async fn`, `pub const unsafe fn`), and
    // a single pass in one order strips only what that order anticipated.
    loop {
        let before = rest.len();
        for qualifier in QUALIFIERS {
            rest = rest.strip_prefix(qualifier).unwrap_or(rest);
        }
        if rest.len() == before {
            break;
        }
    }
    rest.strip_prefix("fn ")?.split(['(', '<']).next()
}
/// all unreachable: a check that observes nothing, reporting confidently.
fn settings_on(file: &str, type_name: &str) -> BTreeSet<String> {
    let source = read(file);
    let mut found = BTreeSet::new();
    let mut depth = 0usize;
    let mut inside = None::<usize>;
    let mut pending_header = false;
    for line in source.lines() {
        let trimmed = line.trim_start();
        // A trait impl (`impl Debug for Ty`) declares no inherent settings, and counting it
        // would fold that trait's methods into the answer.
        if inside.is_none()
            && trimmed.starts_with("impl")
            && !trimmed.contains(" for ")
            && trimmed.contains(type_name)
        {
            pending_header = true;
        }
        if pending_header && line.contains('{') {
            inside = Some(depth);
            pending_header = false;
        }
        if inside.is_some_and(|opened| opened + 1 == depth) {
            // The NAME, without its generic parameters. `with_fallback<I, S>` on the inner
            // type and `with_fallback<I, N>` on the wrapper are the same setting reached the
            // same way, and comparing the two spellings reported a proxy that exists as
            // missing -- a generic parameter renamed to avoid shadowing the wrapper's own is
            // not a hole in the API. (`declared_fn_name` already drops them.)
            // PUBLIC setters only. This rule is about what a CONSUMER can configure, and
            // `pub(crate) fn with_recorder` on `Runner` is not that -- a builder path takes
            // its recorder through `RunContext` at run time. Widening the signature parser
            // to see `pub const fn` also made it see `pub(crate) fn`, and the first thing it
            // reported was that crate-private setter as an unreachable setting.
            if is_public(trimmed)
                && let Some(declared) = declared_fn_name(trimmed)
            {
                for prefix in ["with_", "for_"] {
                    if let Some(name) = declared.strip_prefix(prefix) {
                        found.insert(name.to_string());
                    }
                }
            }
        }
        depth += line.matches('{').count();
        depth = depth.saturating_sub(line.matches('}').count());
        if let Some(opened) = inside
            && depth <= opened
            && !trimmed.starts_with("impl")
        {
            inside = None;
        }
    }
    found
}

#[test]
fn every_setting_is_reachable_from_the_types_that_wrap_it() {
    // This crate has now shipped the same defect four times.
    //
    //   `SessionConfig::with_output_scanner` existed, the security model listed marker
    //   scanning among its defenses, and the builder the README leads with had no way to
    //   switch it on. `Runner::with_spend_ledger` landed on `Runner` alone, so neither
    //   convenience front door could reach the only ceiling that outlives a run. Then
    //   `AgenticNode`, which builds a `Runner` per node, could not reach it either, so a
    //   graph, the shape that spends the most, was the shape the ledger could not see. And
    //   `SubgraphNode`, which builds a `GraphRunner`, could not pass down a `Caller`, so a
    //   nested workflow's records carried no identity while its parent's did.
    //
    // None of them fails a build, a clippy run, or an ordinary test, because a setting
    // nobody can reach is not a compile error. It is a feature that ships and does nothing.
    //
    // So the rule is mechanised for every wrapper: if a type constructs another type
    // internally, everything you can configure on the inner one has to be reachable from the
    // outer one, or be exempted in writing.
    //
    // WHICH PAIRS BELONG HERE, since the table is hand-written and that is what let the fifth
    // one through. A pair belongs when the outer type can produce a *configured* inner value
    // the consumer never holds, `AgenticBuilder::tool()` assembles a `ToolRegistry` for you,
    // so every switch on that registry must be reachable from the builder or nobody using
    // `tool()` can set it. A whole-value setter is the opposite and needs no pair:
    // `AgenticNode::registry(value)`, `with_bounds(value)`, `AgenticRunner::new(config, ..)`
    // all take something the caller built, so every setting on it was already in reach.
    // `AgenticNode` holds a `ToolRegistry` and has no `tool()` shortcut, which is exactly why
    // it is not a fifth pair while the builder is.
    /// (file, type), where a type is declared.
    type Located<'a> = (&'a str, &'a str);
    /// An inner type and every type that constructs one internally.
    type WrapperPair<'a> = (Located<'a>, &'a [Located<'a>]);

    let pairs: [WrapperPair<'_>; 7] = [
        // (inner file, inner type, [(outer file, outer type)])
        (
            ("src/session.rs", "SessionConfig<"),
            &[
                ("src/agentic_runner.rs", "AgenticBuilder<"),
                // The sixth. `AgenticNode::execute` builds
                // `SessionConfig::new(protocol).with_bounds(..)` and nothing else, so a graph
                // node's session had the DEFAULT fence, no output scanner and no evidence
                // scanner -- two of the sixteen defences, unreachable from the graph's
                // model-driven node. Which is the same defect the comment above opens with,
                // one layer over: the setting existed, the security model listed it, and the
                // type a consumer actually configures could not switch it on.
                ("src/graph/node.rs", "AgenticNode<"),
            ],
        ),
        (
            ("src/runner.rs", "Runner<"),
            &[
                ("src/agentic_runner.rs", "AgenticBuilder<"),
                ("src/graph/node.rs", "AgenticNode<"),
            ],
        ),
        (
            // Found by asking, for each inner type ALREADY here, which types call
            // `Inner::new(` in library code. `DelegateTool` builds a `Runner` for the child
            // session it drives, and a delegated specialist accumulating tool evidence is
            // precisely the long run a context strategy exists for.
            ("src/runner.rs", "Runner<"),
            &[("src/tool/delegate.rs", "DelegateTool<")],
        ),
        (
            ("src/graph/runner.rs", "GraphRunner<"),
            &[("src/graph/node.rs", "SubgraphNode<")],
        ),
        (
            ("src/graph/session.rs", "GraphBounds"),
            &[("src/graph/node.rs", "SubgraphNode<")],
        ),
        // The fifth, added after the crate shipped this defect a fifth time. `AgenticBuilder`
        // constructs a `ToolRegistry` internally for `tool()`, and proxied exactly one of its
        // switches: `allow_effectful` was reachable and `with_idempotency_store` was not, so
        // which one you could set without abandoning `tool()` and assembling a registry by
        // hand was an accident. The table above is what let it through, the gate is
        // mechanical, and a mechanical check over a hand-written list of pairs is exactly as
        // complete as the list.
        (
            ("src/tool/mod.rs", "ToolRegistry"),
            &[("src/agentic_runner.rs", "AgenticBuilder<")],
        ),
        // `AgenticBuilder::typed_tool` builds a `TypedTool` for you, which is the same shape
        // as `tool()` building a registry -- so the pair belongs even though the settings
        // below are deliberately NOT proxied. See the exemption for what answers them.
        (
            ("src/tool/typed.rs", "TypedTool<"),
            &[("src/agentic_runner.rs", "AgenticBuilder<")],
        ),
    ];

    // Settings that legitimately do not belong on a wrapper. Each needs a reason, and "we
    // did not get to it" is not one, the point of the list is that adding to it is a
    // decision someone has to write down.
    let exempt: BTreeSet<(&str, &str)> = [
        // A `SubgraphNode` is given a whole `GraphBounds` value through `with_bounds`, so
        // the individual ceilings are reached by composing that value rather than by
        // proxying every field through another type.
        ("SubgraphNode<", "max_super_steps"),
        ("SubgraphNode<", "max_node_visits"),
        ("SubgraphNode<", "max_frontier"),
        ("SubgraphNode<", "wall_clock"),
        ("SubgraphNode<", "max_total_tokens"),
        ("SubgraphNode<", "max_cost_micros"),
        ("SubgraphNode<", "pricing"),
        // `typed_tool` is one call, and being one call is what makes it convenient and what
        // makes it unconfigurable -- there is no tool in hand to configure. Proxying these
        // onto the builder would be worse than not having them: the builder holds many tools,
        // so a `with_timeout` there could not say WHICH. The answer is
        // `TypedTool::from_handler`, which is the same no-schema constructor and returns the
        // tool, so `effectful`/`with_idempotency`/`with_timeout` are all still in reach before
        // `tool()` registers it. Both halves are asserted by
        // `the_no_schema_shortcut_registers_a_read_only_tool_and_says_so`.
        ("AgenticBuilder<", "idempotency"),
        ("AgenticBuilder<", "timeout"),
        // The child's spend is not the child's to meter. `DelegateTool::invoke` reports the
        // whole child `Usage` back through `ToolContext::report_usage` on EVERY outcome, so it
        // lands on the parent's session, counts against the parent's ceilings, and settles on
        // the parent's ledger. A second ledger under the child would either double-count the
        // same tokens or split one invoice across two meters, which is the arrangement that
        // made the ceilings blind in the first place: one owner per number.
        ("DelegateTool<", "spend_ledger"),
        // (`AgenticNode`'s `context_strategy` used to be exempted here, with the reason
        // "AgenticNode and AgenticBuilder both take a whole Bounds" -- which is about a
        // different setting. A context strategy is not a `Bounds`, so nothing about taking one
        // whole put the other in reach. The exemption list exists so that adding to it is a
        // decision someone writes down; this entry's written decision did not cover what it
        // exempted, and the node genuinely could not compact its transcript.)
        // These two bound the IN-MEMORY at-most-once ledger, and they bound it per registry.
        // `AgenticBuilder` owns the registry it assembles and is consumed by its own drivers,
        // so a builder path gets a fresh, empty ledger per run and cannot accumulate across
        // runs at all -- which is the accumulation these caps exist to bound. The knob that
        // does matter on this path is the durable store, and that one IS proxied.
        //
        // A consumer who wants one registry across many runs already assembles it themselves
        // and passes `registry()`, where both caps are in reach.
        ("AgenticBuilder<", "idempotency_ledger_cap"),
        ("AgenticBuilder<", "tracked_run_cap"),
    ]
    .into_iter()
    .collect();

    let mut checked = 0usize;
    let mut missing: Vec<String> = Vec::new();
    for ((inner_file, inner_type), outers) in pairs {
        let required = settings_on(inner_file, inner_type);
        assert!(
            !required.is_empty(),
            "the scan found no settings on {inner_type} in {inner_file}, which means it is \
             matching nothing and every assertion below is vacuous"
        );
        for (outer_file, outer_type) in outers {
            let exposed = settings_on(outer_file, outer_type);
            for name in &required {
                checked += 1;
                if !exposed.contains(name) && !exempt.contains(&(outer_type, name.as_str())) {
                    missing.push(format!("{outer_type} cannot reach {inner_type}::{name}"));
                }
            }
        }
    }

    // An absolute floor, not a formula over the table: written as `>= pairs.len()` it would
    // shrink with the very table it exists to prove was read.
    assert!(
        checked >= 13,
        "only {checked} (inner setting, outer type) pairs checked - the table is not being read"
    );
    assert!(
        missing.is_empty(),
        "these settings exist on an inner type but cannot be reached from the type that \
         constructs it, so a consumer on that path cannot use them at all: {missing:#?}. Add \
         the builder method, or add the pair to `exempt` above with a reason."
    );
}

/// The `fn` names declared directly inside `header` in `file`.
///
/// `header` is matched as the start of a line, so it works for both a trait declaration
/// (`pub trait Provider`) and a trait impl (`impl Provider for RetryProvider`), which is the
/// point: the two sides of the comparison below are read the same way.
fn methods_under(file: &str, header: &str) -> BTreeSet<String> {
    let source = read(file);
    let mut found = BTreeSet::new();
    let mut depth = 0usize;
    let mut inside = None::<usize>;
    let mut pending = false;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if inside.is_none() && trimmed.starts_with(header) {
            pending = true;
        }
        if pending && line.contains('{') {
            inside = Some(depth);
            pending = false;
        }
        if inside.is_some_and(|opened| opened + 1 == depth)
            && let Some(name) = declared_fn_name(trimmed)
        {
            found.insert(name.to_string());
        }
        depth += line.matches('{').count();
        depth = depth.saturating_sub(line.matches('}').count());
        if let Some(opened) = inside
            && depth <= opened
            && !trimmed.starts_with(header)
        {
            inside = None;
        }
    }
    found
}
/// Every method implemented under `header`, with the text of its body.
///
/// [`methods_under`] answers whether a method EXISTS, and that is a different question from
/// whether it does anything. A decorator that implements `native_tool_names` and returns
/// `Vec::new()` discards the inner adapter's answer exactly as completely as one that omits
/// the method and lets the trait default return empty, the run fails before its first model
/// call either way, and an existence check cannot tell those apart. It was the bait that
/// DELETED a forwarding method that got caught; the bait that kept it and answered falsely
/// did not.
fn method_bodies_under(file: &str, header: &str) -> BTreeMap<String, String> {
    let source = read(file);
    let mut found = BTreeMap::new();
    let mut depth = 0usize;
    let mut inside = None::<usize>;
    let mut pending = false;
    let mut current: Option<(String, String)> = None;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if inside.is_none() && trimmed.starts_with(header) {
            pending = true;
        }
        if pending && line.contains('{') {
            inside = Some(depth);
            pending = false;
        }
        let mut declared = false;
        if inside.is_some_and(|opened| opened + 1 == depth)
            && let Some(name) = declared_fn_name(trimmed)
        {
            if let Some((had, body)) = current.take() {
                found.insert(had, body);
            }
            current = Some((name.to_string(), String::new()));
            declared = true;
        }
        // Everything that is not the signature line itself is body, including the
        // continuation lines of a signature broken across several, which carry no call and
        // so cannot make a method look like it forwards when it does not.
        if !declared && let Some((_, body)) = current.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
        depth += line.matches('{').count();
        depth = depth.saturating_sub(line.matches('}').count());
        if let Some(opened) = inside
            && depth <= opened
            && !trimmed.starts_with(header)
        {
            if let Some((had, body)) = current.take() {
                found.insert(had, body);
            }
            inside = None;
        }
    }
    if let Some((had, body)) = current.take() {
        found.insert(had, body);
    }
    found
}

/// Whether `name`, as one decorator implements it, asks the value it wraps for the answer.
///
/// Two ways count. Directly: the body calls the same method on something else. The receiver
/// is deliberately unpinned, `RetryProvider` forwards to `self.inner`, `FallbackProvider` to
/// whichever member it is trying, because what has to be true is that the wrapped value is
/// asked at all, not how it is spelled.
///
/// Or through a DECLARED delegation to a sibling method that does. Declared, not inferred,
/// because whether delegating is legitimate depends on which way it runs, and nothing in the
/// source says which:
///
///   * `RetryNode::run` delegates to its own `run_metered`, and that is the correct
///     direction: `run_metered` is the door that retries AND meters, and `run` drops the
///     usage it has no way to return. Written the other way round, `self.inner.run(..)`, it
///     compiles, reads correctly, returns the wrapped node's answer, and never retries at
///     all. That defect has its own bait, `both_of_a_decorators_doors_decorate`, because on
///     the attempt that succeeds a decorating and a non-decorating implementation return the
///     same value and only the call count can tell them apart.
///   * `Provider::chat_streamed` delegating to `chat` is the same shape and is the defect the
///     provider gate was built for: it collapses a stream into one chunk at the end.
///
/// So the node decorators declare one delegation and the provider decorators declare none.
/// A mechanical rule would have to bless both or refuse both, and either way it would be
/// wrong about one of them.
fn forwards(bodies: &BTreeMap<String, String>, name: &str, delegations: &[(&str, &str)]) -> bool {
    fn walk(
        bodies: &BTreeMap<String, String>,
        name: &str,
        delegations: &[(&str, &str)],
        seen: &mut BTreeSet<String>,
    ) -> bool {
        if !seen.insert(name.to_string()) {
            return false; // a delegation cycle forwards to nothing
        }
        let Some(body) = bodies.get(name) else {
            return false;
        };
        if body.contains(&format!(".{name}(")) {
            return true;
        }
        delegations.iter().any(|(from, to)| {
            *from == name
                && body.contains(&format!("self.{to}("))
                && walk(bodies, to, delegations, seen)
        })
    }
    walk(bodies, name, delegations, &mut BTreeSet::new())
}

/// The library half of a file: everything before its test module.
///
/// Test code is allowed a bare stub provider or a fixture node; it sends nothing anywhere,
/// and counting it would let a fixture satisfy an obligation on the real wire's behalf.
fn library_half(file: &str) -> String {
    let text = read(file);
    // An ATTRIBUTE on its own line, not a mention of one. `src/testing.rs` line 11 is a doc
    // comment reading ``It is `#[cfg(test)]` and never ships``, and a plain substring search
    // cuts that file at its own prose. It costs nothing there, that module defines no
    // `async fn chat`, so this scan skips it either way, but the same sentence in an ADAPTER
    // would drop it from the obligation sweep silently. What stands between that and a green
    // run is the `adapters >= 4` count below, which is a backstop, not a reason to keep a
    // boundary that can be moved by prose. `tests/production_code_cannot_panic.rs` carries
    // the control for this rule (`the_test_boundary_is_an_attribute`).
    match text
        .lines()
        .position(|line| line.trim_start().starts_with("#[cfg(test)]"))
    {
        Some(index) => text.lines().take(index).collect::<Vec<_>>().join(
            "
",
        ),
        None => text,
    }
}

/// Every `fn` in a file's library half, with its body. A name can be declared in more than
/// one `impl` block, so each maps to every body that carries it.
fn fn_bodies_in(file: &str) -> BTreeMap<String, Vec<String>> {
    let source = library_half(file);
    let lines: Vec<&str> = source.lines().collect();
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (start, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        let Some(name) = declared_fn_name(trimmed) else {
            continue;
        };
        let mut depth = 0usize;
        let mut opened = false;
        let mut body = String::new();
        for text in &lines[start..] {
            depth += text.matches('{').count();
            if depth > 0 {
                opened = true;
            }
            depth = depth.saturating_sub(text.matches('}').count());
            body.push_str(text);
            body.push('\n');
            if opened && depth == 0 {
                break;
            }
        }
        found.entry(name.to_string()).or_default().push(body);
    }
    found
}

/// Whether `marker` is reachable from `name`, through calls to functions in the same file.
///
/// A wire does not have to name a guard in the method the trait declares. `openai` factors
/// its streaming door into `chat_streamed_inner`, and `gemini` factors both doors into a
/// `check_inputs` helper that adds a wire-specific refusal on top. A check that reads only
/// the trait method would call the two most carefully factored adapters the broken ones,
/// and a check that reads the whole FILE cannot tell one door from the other.
///
/// `forbidden` is how a door is stopped from borrowing the OTHER door's guard. `anthropic`'s
/// streaming door degrades to `self.chat(..)` when native tools are on, because native replies
/// stream fragmentary tool_use deltas, so a walk that followed it would report the streaming
/// path guarded on the strength of a branch it does not take. Each door owes the obligation on
/// its own path; a helper is a factoring, the other door is a different code path.
fn reaches(
    bodies: &BTreeMap<String, Vec<String>>,
    name: &str,
    marker: &str,
    forbidden: &BTreeSet<&str>,
) -> bool {
    fn walk(
        bodies: &BTreeMap<String, Vec<String>>,
        name: &str,
        marker: &str,
        forbidden: &BTreeSet<&str>,
        seen: &mut BTreeSet<String>,
    ) -> bool {
        if !seen.insert(name.to_string()) {
            return false;
        }
        let Some(here) = bodies.get(name) else {
            return false;
        };
        for body in here {
            if body.contains(marker) {
                return true;
            }
            for called in called_names(body) {
                if called != name
                    && !forbidden.contains(called.as_str())
                    && walk(bodies, &called, marker, forbidden, seen)
                {
                    return true;
                }
            }
        }
        false
    }
    walk(bodies, name, marker, forbidden, &mut BTreeSet::new())
}

/// Every lowercase identifier in `body` that is immediately followed by `(`, every call it
/// could be making. Deliberately over-inclusive: a name that is not a function in this file
/// simply finds nothing when [`reaches`] looks it up.
fn called_names(body: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let bytes: Vec<char> = body.chars().collect();
    let mut word = String::new();
    for (i, ch) in bytes.iter().enumerate() {
        if ch.is_alphanumeric() || *ch == '_' {
            word.push(*ch);
            continue;
        }
        if *ch == '('
            && !word.is_empty()
            && word.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        {
            // `foo.bar(` is a call to `bar`; `fn bar(` is a declaration, not a call.
            let declaration = i >= word.len() + 3
                && bytes[i - word.len() - 3..i - word.len()]
                    .iter()
                    .collect::<String>()
                    == "fn ";
            if !declaration {
                found.insert(word.clone());
            }
        }
        word.clear();
    }
    found
}

#[test]
fn every_provider_decorator_forwards_every_method_of_the_trait() {
    // A provider decorator forwards directly or not at all. `chat_streamed` delegating
    // to `chat` is not forwarding. It is the defect this gate was built for, because the
    // trait's own default does exactly that and collapses the stream into one chunk at the
    // end. See `forwards`, and contrast the node gate, which declares one delegation.
    const NO_DELEGATIONS: &[(&str, &str)] = &[];

    // `Provider`'s methods are defaulted so an EXTERNAL implementation still compiles, an
    // endpoint with no model listing, a transport with no true streaming. That is the right
    // call for an implementation, and a trap for a DECORATOR, which is not implementing the
    // trait so much as passing it along: a decorator that forgets one compiles, and the
    // default silently answers on the inner adapter's behalf with something false.
    //
    // All four forgot two of them. `chat_streamed`'s default calls `self.chat`, so wrapping
    // an adapter in retry, which every real deployment does, turned every streamed run into
    // a single chunk at the end. `native_tool_names`'s default is empty, and
    // `AgenticBuilder::run` refuses a native-mode run whose provider advertises nothing, so
    // wrapping a correctly wired native adapter made the run fail before its first model
    // call. Neither failed a build, a clippy run, or a test.
    //
    // `Provider` will grow again, it has twice, so the question is asked mechanically.
    let required = methods_under("src/provider/mod.rs", "pub trait Provider");
    assert!(
        required.len() >= 5,
        "only {} methods found on the trait, so this comparison is nearly vacuous: {required:?}",
        required.len()
    );

    let decorators = [
        (
            "src/provider/retry.rs",
            "impl<P: Provider> Provider for RetryProvider<P>",
        ),
        (
            "src/provider/cache.rs",
            "impl<P: Provider> Provider for CachedProvider<P>",
        ),
        (
            "src/provider/rate_limit.rs",
            "impl<P: Provider> Provider for RateLimitedProvider<P>",
        ),
        (
            "src/provider/fallback.rs",
            "impl Provider for FallbackProvider",
        ),
    ];

    // A method a decorator deliberately does not forward. Each needs a reason, and the
    // reason has to be better than "it varies", the whole finding above is that forgetting
    // one is silent, so an exemption is a claim that the DEFAULT is the right answer here.
    let exempt: BTreeSet<(&str, &str)> = [
        // `FallbackProvider::id`. Which member serves is decided per call, and `mark_failed`
        // does not touch `last_served`, so after a chain that failed end to end, forwarding
        // would name whoever last SUCCEEDED, a member that certainly did not run this time.
        // Telemetry and error text read this, and a confidently wrong transport name is
        // worse there than an absent one. Attribution that must be right comes from
        // `reply.provider`, which the serving member stamps.
        ("impl Provider for FallbackProvider", "id"),
    ]
    .into_iter()
    .collect();

    let mut missing: Vec<String> = Vec::new();
    let mut checked = 0usize;
    for (file, header) in decorators {
        let bodies = method_bodies_under(file, header);
        assert!(
            !bodies.is_empty(),
            "found no methods under `{header}` in {file}, the scan is matching nothing and \
             every assertion here is vacuous"
        );
        // The two scanners answer different questions and the second is the one this test's
        // Reading a body is the check that can go quiet without anything looking wrong: it
        // would report every method as not forwarding, which reads as a real finding
        // rather than a broken tool. If it ever matches nothing at all, it has broken.
        assert!(
            required
                .iter()
                .any(|name| forwards(&bodies, name, NO_DELEGATIONS)),
            "`{header}` in {file} implements {} methods and forwards none of them by this \
             scan, which is not a decorator, the body scan has broken",
            bodies.len()
        );
        for name in &required {
            if exempt.contains(&(header, name.as_str())) {
                continue;
            }
            checked += 1;
            if !bodies.contains_key(name) {
                missing.push(format!(
                    "{header} does not implement `{name}`, so the trait's DEFAULT answers"
                ));
            } else if !forwards(&bodies, name, NO_DELEGATIONS) {
                missing.push(format!(
                    "{header} implements `{name}` without asking the provider it wraps, so \
                     the inner adapter's answer is discarded"
                ));
            }
        }
    }
    assert!(
        checked >= 16,
        "only {checked} (decorator, method) pairs checked, the tables are not being read"
    );
    assert!(
        missing.is_empty(),
        "a decorator that does not forward a method answers on the inner adapter's behalf, \
         which is silently wrong rather than absent, and answering falsely is the same \
         defect as not answering at all: {missing:#?}"
    );
}

#[test]
fn every_node_decorator_forwards_every_method_of_the_trait() {
    // The same question as the provider gate above, asked of the OTHER decorator family,
    // and it had never been asked, which is how both node decorators came to drop
    // `run_metered`.
    //
    // `Node::run_metered` is defaulted so a pure node stays a one-method implementation: its
    // default delegates to `run` and reports `Usage::default()`, which is the truthful answer
    // for a closure that makes no model calls. For a DECORATOR it is a lie. `RetryNode` and
    // `FallbackNode` both took it, so wrapping an `AgenticNode` in either reported zero spend
    // to `GraphBounds`, on the two nodes that multiply spend the most, since a retry runs the
    // model up to `max_retries + 1` times and a failover runs two whole sessions.
    //
    // Asked mechanically because `Node` will grow again, exactly as `Provider` has twice.
    let required = methods_under("src/graph/node.rs", "pub trait Node<S: GraphState>");
    assert!(
        required.len() >= 4,
        "only {} methods found on the trait, so this comparison is nearly vacuous: {required:?}",
        required.len()
    );

    let decorators = [
        (
            "src/graph/node.rs",
            "impl<S: GraphState> Node<S> for RetryNode<S>",
        ),
        (
            "src/graph/node.rs",
            "impl<S: GraphState> Node<S> for FallbackNode<S>",
        ),
    ];

    // Both node decorators route `run` through their own `run_metered`, which is the door
    // that decorates. See `forwards` for why this is declared rather than inferred.
    const DELEGATIONS: &[(&str, &str)] = &[("run", "run_metered")];

    // A method a node decorator deliberately does not forward. Same bar as the provider
    // gate: the reason has to be a claim that NOT forwarding is right here, not "it varies".
    let exempt: BTreeSet<(&str, &str)> = [
        // `FallbackNode::name`. A fallback is not either of the nodes it holds, and
        // `FallbackNode::new` takes a name of its own precisely so it can be named as the
        // pair it is. Forwarding would put whichever child it was built over into the graph
        // trail under this node's identity, two names for one node, and one name for two.
        ("impl<S: GraphState> Node<S> for FallbackNode<S>", "name"),
    ]
    .into_iter()
    .collect();

    let mut missing: Vec<String> = Vec::new();
    let mut checked = 0usize;
    for (file, header) in decorators {
        let bodies = method_bodies_under(file, header);
        assert!(
            !bodies.is_empty(),
            "found no methods under `{header}` in {file}, the scan is matching nothing and \
             every assertion here is vacuous"
        );
        // The body scan is the one that can go quiet without anything looking wrong: it
        // would report every method as not forwarding, which reads as a real finding rather
        // than a broken tool. If it ever matches nothing at all, it has broken.
        assert!(
            required
                .iter()
                .any(|name| forwards(&bodies, name, DELEGATIONS)),
            "`{header}` in {file} implements {} methods and forwards none of them by this \
             scan, which is not a decorator, the body scan has broken",
            bodies.len()
        );
        for name in &required {
            if exempt.contains(&(header, name.as_str())) {
                continue;
            }
            checked += 1;
            if !bodies.contains_key(name) {
                missing.push(format!(
                    "{header} does not implement `{name}`, so the trait's DEFAULT answers"
                ));
            } else if !forwards(&bodies, name, DELEGATIONS) {
                missing.push(format!(
                    "{header} implements `{name}` without asking the node it wraps, so the \
                     wrapped node's answer is discarded"
                ));
            }
        }
    }
    assert!(
        checked >= 7,
        "only {checked} (decorator, method) pairs checked, the tables are not being read"
    );
    assert!(
        missing.is_empty(),
        "a node decorator that does not forward a method lets the trait's DEFAULT answer on \
         the inner node's behalf. For `run_metered` that answer is \"it spent nothing\", which \
         is what made a graph's aggregate ceilings blind to every retried model call, and a \
         method that is implemented but answers without asking is the same defect wearing a \
         body: {missing:#?}"
    );
}

#[test]
fn no_match_over_provenance_carries_a_wildcard_arm() {
    // `Provenance`'s doc states the rule outright: "Deliberately exhaustive - no
    // `#[non_exhaustive]`: the tiers are the security contract, and code that routes content
    // by trust must break loudly if a tier is ever added. A wildcard arm over provenance is
    // exactly the silent mishandling of untrusted content this type exists to prevent."
    //
    // `GroundingBuilder::build` had one. It behaved identically today and would have
    // rendered a fourth tier UNFENCED the day one was added, compiling clean, while
    // `Template::render_value` two files away refused. The rule was understood and applied on
    // one side, which is the whole reason it is now asked mechanically rather than
    // remembered.
    let mut offenders: Vec<String> = Vec::new();
    let mut scanned = 0usize;
    for path in walk(&root().join("src")) {
        let source = std::fs::read_to_string(&path).expect("readable source");
        // Split on `match`, keep blocks that route by provenance, and look for a bare `_`
        // arm before the block's own closing brace. Crude, and enough: the question is
        // whether a wildcard sits beside a `Provenance::` arm, not how Rust parses.
        for block in source.split("match ").skip(1) {
            let head: String = block.chars().take(400).collect();
            if !head.contains("Provenance::") {
                continue;
            }
            scanned += 1;
            let body = head.split("\n        }").next().unwrap_or(&head);
            if body.contains("_ =>") {
                offenders.push(format!(
                    "{}: {}",
                    path.display(),
                    body.lines().take(4).collect::<Vec<_>>().join(" / ")
                ));
            }
        }
    }
    assert!(
        scanned >= 2,
        "found {scanned} matches over Provenance - the scan is not finding the sites it \
         exists to check, so this assertion proves nothing"
    );
    assert!(
        offenders.is_empty(),
        "a wildcard arm over provenance renders an unrecognised trust tier verbatim, which \
         is the failure direction that matters: {offenders:#?}"
    );
}

#[test]
fn a_module_that_needs_the_client_ring_is_gated_behind_it() {
    // `--no-default-features` is the kernel-only build, and it is the whole point of the
    // sans-IO claim: the reasoning loop runs "identically in unit tests, on a server, or split
    // across machines". A module declared unconditionally while importing the client ring
    // breaks that build and nothing else notices, because every ordinary `cargo test` runs
    // with default features on.
    //
    // `ledger` shipped exactly that way, `pub mod ledger;` beside a `use crate::tool::Caller`
    // and an `async_trait`, and the kernel stopped compiling. The rule is mechanical, so it
    // is asked mechanically rather than remembered.
    let lib = read("src/lib.rs");

    // The dependencies and modules that only exist with `client` on.
    let client_only = [
        "use async_trait",
        "use reqwest",
        "use tokio",
        "use futures_util",
        "use crate::tool",
        "use crate::provider",
        "use crate::record",
        "use crate::runner",
        "use crate::graph",
        "use crate::ledger",
    ];

    let mut checked = 0usize;
    let mut ungated: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(root().join("src")).expect("src/ exists") {
        let path = entry.expect("readable entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if name == "lib" || name == "testing" {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("readable module");
        // Only what the module itself needs, not what its `#[cfg(test)]` block borrows: a
        // test module may use the client ring in a kernel-only file, and does.
        let cut = source.find("\n#[cfg(test)]").unwrap_or(source.len());
        let body = &source[..cut];
        if !client_only.iter().any(|needle| body.contains(needle)) {
            continue;
        }
        checked += 1;

        // The declaration in lib.rs, and the line before it.
        let declaration = format!("pub mod {name};");
        let at = match lib.find(&declaration) {
            Some(at) => at,
            None => continue, // a private module, or one declared elsewhere
        };
        let preceding: String = lib[..at]
            .lines()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .join(" ");
        if !preceding.contains("cfg(feature = \"client\")")
            && !preceding.contains("cfg(feature = \"mcp\")")
        {
            ungated.push(name.to_string());
        }
    }

    assert!(
        checked >= 6,
        "only {checked} modules were found to need the client ring, so this scan is not \
         reading what it thinks it is"
    );
    assert!(
        ungated.is_empty(),
        "these modules import the client ring but are declared unconditionally, so \
         `--no-default-features` cannot compile: {ungated:?}. Gate the `pub mod` (and its \
         prelude re-export) behind `client`."
    );
}

#[test]
fn everything_the_unreleased_changelog_says_it_added_actually_exists() {
    // The CHANGELOG is the document a consumer migrates from, and nothing checked the API
    // paths in it, `no_doc_sample_names_an_api_that_does_not_exist` reads README.md,
    // docs/*.md and the example READMEs, and stops there.
    //
    // It had a ghost: an **Added** entry for `AgenticSession::note`, a method added and then
    // folded into `record_note` inside the same unreleased cycle. A reader of that entry
    // would have reached for something that does not exist.
    //
    // Scoped to **Added, under Unreleased**, and that scope is the whole trick. Released
    // sections legitimately name APIs that are gone, describing a removal is their job, and
    // a `Changed` entry legitimately names the old spelling beside the new one. An entry
    // under `Added` claiming something exists is the one case with no honest exception.
    let changelog = read("CHANGELOG.md");
    let unreleased = changelog
        .split("## [Unreleased]")
        .nth(1)
        .expect("the changelog has an Unreleased section");
    let unreleased = unreleased
        .split("\n## [")
        .next()
        .expect("the Unreleased section ends at the next release heading");
    let added = match unreleased.split("### Added").nth(1) {
        Some(rest) => rest.split("\n### ").next().unwrap_or(rest),
        None => return, // nothing added this cycle
    };

    let exposed = type_method_pairs(&read("api/public-api.txt"));
    assert!(
        exposed.len() > 100,
        "parsed only {} pairs from api/public-api.txt, a matcher that finds nothing passes \
         this test while checking nothing",
        exposed.len()
    );
    let known_types: BTreeSet<&String> = exposed.iter().map(|(name, _)| name).collect();

    let mut checked = 0usize;
    let mut missing: Vec<String> = Vec::new();
    for (ty, method) in type_method_pairs(added) {
        // Only types the surface actually exposes: a prose mention of some other crate's
        // `Foo::bar` is not this file's business.
        if !known_types.contains(&ty) {
            continue;
        }
        checked += 1;
        if !exposed.contains(&(ty.clone(), method.clone())) {
            missing.push(format!("{ty}::{method}"));
        }
    }

    assert!(
        checked >= 10,
        "only {checked} API paths found under Unreleased/Added, the scan is not reading the \
         section it names, so this assertion proves nothing"
    );
    assert!(
        missing.is_empty(),
        "the changelog says these were ADDED, and the committed public surface does not \
         have them: {missing:?}.\n\
         THREE causes, and the third is the one that keeps happening:\n\
         (1) the entry describes something removed again before release - delete it, a \
         reader will reach for it;\n\
         (2) `api/public-api.txt` is stale - regenerate it;\n\
         (3) the entry names a PRIVATE or NONEXISTENT path in prose - to say it does not \
         exist, or to describe an internal helper. This test reads any `Type::method` \
         under Added as a claim that the path is now public, and cannot tell those \
         apart. Write it as prose instead - \"the node's execute path\", \"with_native_tools \
         on the Provider trait\" - which is clearer anyway for a reader who cannot call it."
    );
}

#[test]
fn the_unreleased_changelog_has_one_heading_per_category() {
    // Keep a Changelog gives each category one list, and the Unreleased section had grown
    // three `### Fixed` and two `### Security`, one of the latter empty. A reader scanning
    // for what was fixed found three separate lists and no reason to expect a third.
    //
    // It happens the same way every time: an entry is appended under a heading that is
    // written out again rather than found, and the duplicate is invisible in a diff because
    // both spellings are correct markdown.
    let changelog = read("CHANGELOG.md");
    let unreleased = changelog
        .split("## [Unreleased]")
        .nth(1)
        .expect("the changelog has an Unreleased section");
    let unreleased = unreleased
        .split(
            "
## [",
        )
        .next()
        .expect("Unreleased ends at the next release heading");
    // Right after a release the section is empty by design, and Keep a Changelog's empty
    // body is the one placeholder `no_changelog_placeholder_is_stranded_without_its_heading`
    // already polices. Anything else with no headings is a split reading the wrong text.
    if unreleased.trim() == "Nothing yet." {
        return;
    }

    let mut seen: Vec<&str> = Vec::new();
    let mut duplicated: Vec<&str> = Vec::new();
    let mut empty: Vec<&str> = Vec::new();
    for block in unreleased
        .split(
            "
### ",
        )
        .skip(1)
    {
        let name = block.lines().next().unwrap_or("").trim();
        if seen.contains(&name) {
            duplicated.push(name);
        }
        seen.push(name);
        if !block.contains(
            "
- ",
        ) {
            empty.push(name);
        }
    }

    assert!(
        !seen.is_empty(),
        "no headings found under Unreleased - the split is not reading the section it names"
    );
    assert!(
        duplicated.is_empty(),
        "these categories appear more than once under Unreleased, so their entries are split          across separate lists: {duplicated:?}"
    );
    assert!(
        empty.is_empty(),
        "these headings under Unreleased carry no entries: {empty:?}"
    );
}

/// No operator-facing message carries a run of spaces where a line break was folded away.
///
/// Rust's `\`-at-end-of-line continuation eats the newline AND the indentation that follows
/// it, which is why every long message in this crate is written that way. Drop the backslash
/// and the literal keeps the indentation instead: the compiler is happy, every test that
/// matches on a substring is happy, and the consumer reads
///
/// ```text
/// subgraph `x` hit an interrupt and no `on_interrupt` was set, so there is
///          nowhere for the pause to go
/// ```
///
/// Four of these had shipped, two attachment refusals, the Gemini URL refusal, and the
/// subgraph interrupt error. They are the text a consumer sees at the moment the library
/// refuses them, which is the worst moment to look unfinished.
///
/// Library code only. A test's assertion message is read once by whoever broke the test.
#[test]
fn no_library_message_carries_a_folded_line_break() {
    let mut offenders: Vec<String> = Vec::new();
    for path in walk(&root().join("src")) {
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("a source file reads");
        // Everything from the file's own `#[cfg(test)]` module to the end is test code. The
        // assumption that the module is last, and is a module, is asserted below rather than
        // trusted, an inline `#[cfg(test)] fn` mid-file would silently exempt the rest.
        let mut lines = text.lines().enumerate().peekable();
        let mut library: Vec<(usize, &str)> = Vec::new();
        while let Some((number, line)) = lines.next() {
            if line.starts_with("#[cfg(test)]") {
                let next = lines.peek().map(|(_, l)| *l).unwrap_or("");
                assert!(
                    next.starts_with("mod "),
                    "{}:{} a top-level #[cfg(test)] that is not a module would exempt every \
                     line after it from this gate",
                    path.display(),
                    number + 1
                );
                break;
            }
            library.push((number + 1, line));
        }

        for (number, line) in library {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            for literal in string_literals(line) {
                if folds_a_line_break(&literal) && literal.chars().any(char::is_alphabetic) {
                    offenders.push(format!("{}:{number}  {literal}", path.display()));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these library strings fold a line break into a run of spaces - re-add the trailing \
         `\\` so the continuation eats the indentation:\n  {}",
        offenders.join("\n  ")
    );
}

/// Whether a literal contains the run of spaces a folded `\\` continuation leaves behind.
///
/// Three or more spaces between two non-space characters. Leading and trailing runs are
/// ordinary padding (`"  finished  : {x}"`), and the one legitimate INTERNAL run is a
/// literal that renders indented output - the DOT and Mermaid writers - where the run
/// follows an escaped newline and is a few columns wide. A folded continuation's run is the
/// source file's own indentation, twenty-odd columns, so the two do not overlap.
///
/// The escaped-newline case is not hypothetical and is why this is not a `contains("   ")`.
/// The first repair of these four messages replaced the space run with `\\n` plus the same
/// indentation - the same defect wearing an escape - and the first version of this gate
/// exempted every literal containing `\\n`, so it passed. A test that read one of the
/// messages caught it.
fn folds_a_line_break(literal: &str) -> bool {
    let chars: Vec<char> = literal.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != ' ' {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i] == ' ' {
            i += 1;
        }
        // Leading or trailing: padding, not a fold.
        if start == 0 || i >= chars.len() || i - start < 3 {
            continue;
        }
        let after_escaped_newline =
            start >= 2 && chars[start - 1] == 'n' && chars[start - 2] == '\\';
        if after_escaped_newline && i - start <= 8 {
            continue;
        }
        return true;
    }
    false
}

/// The string literals on one line of Rust, without their quotes.
///
/// Deliberately simple: it skips a line containing a raw string or an escaped quote rather
/// than trying to lex them, because the alternative is a half-lexer that is wrong in a way
/// nobody notices. The messages this gate is about are ordinary literals.
fn string_literals(line: &str) -> Vec<String> {
    if line.contains("r\"") || line.contains("r#") || line.contains("\\\"") {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('"') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else {
            break;
        };
        found.push(after[..close].to_string());
        rest = &after[close + 1..];
    }
    found
}

/// The half of a source file that ships, with the test module cut off.
///
/// Line endings are normalized first, and that is the entire reason this exists rather than
/// the substring search that used to sit at each call site. That search needed the attribute
/// and `mod` on consecutive lines joined by a bare newline; a CRLF checkout puts a carriage
/// return between them, so the cut matched nothing, the whole file INCLUDING its test module
/// was scanned as shipping code, and the ceiling gate reported a test fixture as an unpinned
/// ceiling. Found by running the suite in a worktree that had been checked out with the
/// platform default, where it failed on a tree byte-identical to the one where it passed.
///
/// A gate whose verdict depends on who checked the repository out is, in this repository's own
/// words, "the worst kind of gate", the reasoning `.gitattributes` was written down for.
/// That file now pins `*.rs` so the situation does not arise; this makes the gate correct even
/// where it does. `production_code_cannot_panic.rs` reached the same conclusion about the same
/// boundary and went line-wise for a different reason: a doc comment that names the attribute
/// in prose.
fn shipping_half(source: &str) -> String {
    let source = source.replace("\r\n", "\n");
    match source.find("\n#[cfg(test)]\nmod ") {
        Some(at) => source[..at].to_string(),
        None => source,
    }
}

/// Every ceiling constant is pinned to a literal somewhere.
///
/// `provider::tests::the_memory_bounds_are_pinned_to_absolute_numbers` explains why, and its
/// reasoning applies to the whole crate rather than to the three constants it names: *"every
/// test that exercised them derived its input FROM them, `vec![b'x'; MAX_RESPONSE_BYTES +
/// 1024]`, so multiplying a cap by a hundred grew the fixture with it and the suite stayed
/// green. The bound moved and nothing measured it."*
///
/// It pinned three. A sweep found **eighteen** constants of that shape and **five** pinned, so
/// thirteen could be raised without a single assertion noticing, among them every MCP cap,
/// which bounds text a remote server controls on its way into the trusted system prompt.
///
/// This is the guard against that recurring: a table listing some of a set passes exactly as
/// well as one listing all of it, so the set is computed rather than written down.
#[test]
fn every_ceiling_constant_is_pinned_to_a_literal() {
    // `pub(crate)` is deliberately in this pattern. The first version of this sweep matched
    // only `pub` and plain `const`, and silently missed `MAX_RESPONSE_BYTES`, a sweep for
    // subset-listing that was itself listing a subset.
    fn declared_name(line: &str) -> Option<&str> {
        let line = line.trim_start();
        let rest = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub(super) "))
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        let rest = rest.strip_prefix("const ")?;
        let name = rest.split(':').next()?.trim();
        (!name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        .then_some(name)
    }

    // A ceiling: something that bounds how much material, or how much time, the process will
    // hold, forward, or wait for.
    //
    // Names, because there is nothing in the type of a `usize` that says it is a bound. So
    // this is a tripwire for the naming convention the crate actually uses, not a proof that
    // every ceiling is pinned: a constant called `EVIDENCE_CEILING` or `BODY_LEN` would slip
    // past it. Said plainly here rather than left for someone to discover the gate was
    // narrower than its name.
    const CEILING_WORDS: &[&str] = &["CAP", "MAX", "BYTES", "LIMIT", "TIMEOUT", "SLACK"];

    let mut declared: Vec<(String, String)> = Vec::new();
    let mut sources: Vec<String> = Vec::new();
    let mut stack = vec![root().join("src")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("src is readable") {
            let path = entry.expect("a readable entry").path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("a readable source file");
            // Constants declared inside the test module are fixtures, not ceilings.
            let library = shipping_half(&source);
            for line in library.lines() {
                if let Some(name) = declared_name(line)
                    && CEILING_WORDS.iter().any(|word| name.contains(word))
                {
                    declared.push((name.to_string(), path.display().to_string()));
                }
            }
            sources.push(source);
        }
    }

    let unpinned: Vec<String> = declared
        .iter()
        .filter(|(name, _)| {
            let pin = format!("assert_eq!({name},");
            !sources.iter().any(|source| source.contains(&pin))
        })
        .map(|(name, file)| format!("{name}  ({file})"))
        .collect();

    // Both halves of the scope, because a sweep that found nothing passes perfectly.
    assert!(
        declared.len() >= 15,
        "the sweep found only {} ceiling constants. It has gone stale, not clean",
        declared.len()
    );
    assert!(
        sources.len() > 20,
        "the sweep read only {} source files",
        sources.len()
    );
    assert!(
        unpinned.is_empty(),
        "every ceiling must be pinned to a literal, so raising one shows up in a diff with \
         its consequence written next to it. A test that derives its fixture from the \
         constant cannot fail when the constant grows. Unpinned:\n  {}",
        unpinned.join("\n  ")
    );
}

/// Every serialized enum has its wire tokens pinned somewhere.
///
/// A `Serialize` enum's variant names are a **wire format**: they land in stored step records,
/// node records and checkpoints, and `STABILITY.md` promises a checkpoint written today resumes
/// tomorrow. Renaming a variant compiles, passes every behavioural test, and makes yesterday's
/// data unreadable. There is no failure until a consumer loads an old row.
///
/// Seven enums in this crate serialize. Five had a token test; `Provenance` (the trust tier
/// itself) and `AttachmentSource` (inside every `Message`, and so inside every
/// `SessionCheckpoint`) had none at all. This computes the set instead of trusting that the
/// next one gets remembered.
///
/// It checks that each enum is *named* in the wire tests, not that every variant is covered,
/// completeness is forced per-enum, by an exhaustive `match` beside each table. Where the enum
/// is `#[non_exhaustive]` that match has to live in-crate, because an external test crate is
/// required to write a wildcard arm.
#[test]
fn every_serialized_enum_has_its_wire_tokens_pinned() {
    let mut enums: Vec<(String, String)> = Vec::new();
    let mut stack = vec![root().join("src")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("src is readable") {
            let path = entry.expect("a readable entry").path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("a readable source file");
            let library = shipping_half(&source);
            // A `derive` carrying Serialize, then attributes, then `pub enum NAME`.
            let lines: Vec<&str> = library.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if !(line.trim_start().starts_with("#[derive(") && line.contains("Serialize")) {
                    continue;
                }
                for probe in lines.iter().skip(i + 1).take(6) {
                    let probe = probe.trim_start();
                    if probe.starts_with("#[") {
                        continue;
                    }
                    if let Some(rest) = probe.strip_prefix("pub enum ") {
                        let name = rest
                            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                            .next()
                            .unwrap_or("");
                        if !name.is_empty() {
                            enums.push((name.to_string(), path.display().to_string()));
                        }
                    }
                    break;
                }
            }
        }
    }

    let wire = std::fs::read_to_string(root().join("tests/wire_compatibility.rs"))
        .expect("the wire test is readable");
    let unpinned: Vec<String> = enums
        .iter()
        .filter(|(name, _)| !wire.contains(&format!("{name}::")))
        .map(|(name, file)| format!("{name}  ({file})"))
        .collect();

    // A sweep that found nothing passes perfectly.
    assert!(
        enums.len() >= 6,
        "the sweep found only {} serialized enums. It has gone stale, not clean",
        enums.len()
    );
    assert!(
        unpinned.is_empty(),
        "every serialized enum's wire tokens must be pinned in tests/wire_compatibility.rs. \
         A renamed variant compiles and passes every behavioural test; the only thing it \
         breaks is a consumer loading data written yesterday. Unpinned:\n  {}",
        unpinned.join("\n  ")
    );
}

/// A comment that cites a test by name must cite one that exists.
///
/// `AgenticSession::start` closed a security argument by citing a test named
/// "a_queued_batch_call_is_refused_when_a_resumed_session_is_already_over_budget", saying the
/// QUEUED call was correctly refused there while the pending one was not. No such test existed,
/// and
/// no such refusal did either, the distinction had been removed by the batch turn, and the
/// citation outlived it. (The name above is deliberately not in backticks: this gate would
/// otherwise flag its own example, and exempting a file is how a gate quietly covers less than
/// it says.)
///
/// A citation is the strongest claim a comment can make, because it reads as **already
/// verified**: a reader stops checking at the name. That is exactly why it needs checking.
///
/// Scoped to names shaped like this crate's tests, they read as sentences, so the prefix is a
/// reliable signal, rather than to every backticked identifier. A sweep of all of them flags
/// 46 names that resolve to nothing, nearly all struct fields, example directory names, macro
/// names and items from other crates. That gate would need a long exemption list, and a list
/// nobody can read stops being a gate.
#[test]
fn every_test_cited_by_name_exists() {
    const SENTENCE_PREFIXES: &[&str] = &[
        "a_", "an_", "the_", "every_", "no_", "two_", "when_", "exactly_", "only_", "one_",
    ];

    fn rust_and_markdown(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_and_markdown(&path, out);
            } else if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("rs") | Some("md")
            ) {
                out.push(path);
            }
        }
    }

    let mut files = Vec::new();
    for dir in ["src", "docs", "tests"] {
        rust_and_markdown(&root().join(dir), &mut files);
    }
    assert!(
        files.len() > 30,
        "the sweep found only {} files - it has gone stale, not clean",
        files.len()
    );

    // Everything defined anywhere, so a citation may point at a test in another file.
    let mut defined: BTreeSet<String> = BTreeSet::new();
    for dir in ["src", "tests", "examples"] {
        let mut sources = Vec::new();
        rust_and_markdown(&root().join(dir), &mut sources);
        for path in sources {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (index, _) in text.match_indices("fn ") {
                let name: String = text[index + 3..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    defined.insert(name);
                }
            }
        }
    }

    let mut cited = 0usize;
    let mut dangling: Vec<String> = Vec::new();
    for path in &files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for chunk in text.split('`').skip(1).step_by(2) {
            let looks_like_a_test = chunk.len() >= 15
                && chunk
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                && SENTENCE_PREFIXES.iter().any(|p| chunk.starts_with(p));
            if !looks_like_a_test {
                continue;
            }
            cited += 1;
            if !defined.contains(chunk) {
                dangling.push(format!("{}  cites `{chunk}`", path.display()));
            }
        }
    }

    assert!(
        cited >= 5,
        "only {cited} test citations found - the prefix list or the scan has gone stale"
    );
    assert!(
        dangling.is_empty(),
        "a comment cites a test that does not exist. Either the test was renamed or removed, \
         or the behaviour it described was - and a citation outliving its subject reads as \
         proof to everyone after:\n  {}",
        dangling.join("\n  ")
    );
}

/// A variant named in the prose must be a variant that exists.
///
/// `Turn::RunTool` became `Turn::RunTools` when the batch turn landed, and three example
/// READMEs kept the old name, one of them inside a fenced code sample, directly beneath a
/// paragraph explaining that `Turn` is deliberately exhaustive *"so a driver that does not
/// handle every state fails to compile rather than silently doing nothing"*. The sample did not
/// compile, and nothing said so: a `.md` file is not built, and the example's real source had
/// been updated correctly, so every gate in the crate was green.
///
/// Prose is where a reader learns the API before they ever compile anything. A renamed variant
/// that lives on in the docs is a paste that fails for somebody who did nothing wrong.
/// Every variant of every public enum is named somewhere in the suite.
///
/// `ToolDenial::EffectfulNotAllowed` was constructed by the registry and asserted by nothing,
/// in a crate whose first ground rule is that the allow-list is closed. It was found by
/// reading the enum and asking which variant no test mentions, a question worth asking
/// mechanically, because the answer changes every time a variant is added and nobody is
/// reminded to look.
///
/// This is the **floor**, not the ceiling: being named in a test is far weaker than having
/// its behaviour asserted, and a variant that appears only inside an exhaustive `match` in
/// some other test passes this. It is still the check that would have caught that one, and
/// the cost of keeping it true is a line in whichever test already covers the new case.
///
/// Deliberately not a list of enums. A gate that enumerates what it checks goes stale the
/// moment a type is added, which is the same defect one level up.
#[test]
fn every_public_enum_variant_is_named_by_some_test() {
    fn rust_files(dir: PathBuf, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    const TEST_MODULE: &str = "#[cfg(test)]";

    let mut library = Vec::new();
    rust_files(root().join("src"), &mut library);
    let mut integration = Vec::new();
    rust_files(root().join("tests"), &mut integration);

    // The corpus a variant has to appear in: every integration test in full, plus each
    // library file's own test module. Asserted non-empty, because a scan that reads nothing
    // reports every variant as covered and looks exactly like a suite that covers them,
    // the first cut of this check built its corpus wrongly and cleared four variants that
    // were in fact fine, which is the same mistake wearing the other face.
    let mut corpus = String::new();
    for path in &integration {
        corpus.push_str(&std::fs::read_to_string(path).expect("a readable test file"));
        corpus.push('\n');
    }
    for path in &library {
        let text = std::fs::read_to_string(path).expect("a readable source file");
        if let Some(at) = text.find(TEST_MODULE) {
            corpus.push_str(&text[at..]);
            corpus.push('\n');
        }
    }
    assert!(
        integration.len() >= 10 && corpus.len() > 500_000,
        "the corpus is {} chars from {} integration files. That is not this suite, so every \
         assertion below is vacuous",
        corpus.len(),
        integration.len()
    );

    // Variants of every `pub enum`, read from the library half of each file only: an enum
    // declared inside a test module is a fixture, not a shipped type.
    let mut variants: Vec<(String, String, String)> = Vec::new();
    for path in &library {
        let text = std::fs::read_to_string(path).expect("a readable source file");
        let body = match text.find(TEST_MODULE) {
            Some(at) => &text[..at],
            None => &text[..],
        };
        let shown = path
            .strip_prefix(root())
            .unwrap_or(path)
            .display()
            .to_string();
        let mut rest = body;
        while let Some(at) = rest.find("pub enum ") {
            let after = &rest[at + "pub enum ".len()..];
            let Some(brace) = after.find('{') else { break };
            let name = after[..brace].trim().to_string();
            let mut depth = 1usize;
            let mut end = brace + 1;
            for (index, byte) in after[brace + 1..].bytes().enumerate() {
                match byte {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = brace + 1 + index;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            for line in after[brace + 1..end].lines() {
                // A variant sits at one indent inside the block and opens with a capital.
                let trimmed = line.trim();
                if !line.starts_with("    ") || line.starts_with("     ") {
                    continue;
                }
                let ident: String = trimmed
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if ident.is_empty() || !ident.starts_with(|c: char| c.is_ascii_uppercase()) {
                    continue;
                }
                let next = trimmed[ident.len()..].trim_start().chars().next();
                if matches!(next, Some(',') | Some('(') | Some('{')) {
                    variants.push((name.clone(), ident, shown.clone()));
                }
            }
            rest = &after[end..];
        }
    }
    assert!(
        variants.len() > 80,
        "the enum scan found only {} variants. It has gone stale, not clean",
        variants.len()
    );

    let unnamed: Vec<String> = variants
        .iter()
        .filter(|(_, variant, _)| !corpus.contains(variant.as_str()))
        .map(|(enum_name, variant, file)| format!("{enum_name}::{variant}  ({file})"))
        .collect();
    assert!(
        unnamed.is_empty(),
        "these variants are constructed by the library and mentioned by no test at all, \
         which is the state `ToolDenial::EffectfulNotAllowed` shipped in: {unnamed:?}"
    );
}

#[test]
fn every_enum_variant_named_in_the_docs_exists() {
    fn files_with(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                files_with(&path, ext, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
                out.push(path);
            }
        }
    }

    // The crate's own enums, read out of the source rather than listed here.
    let mut variants: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut sources = Vec::new();
    files_with(&root().join("src"), "rs", &mut sources);
    for path in &sources {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let mut current: Option<String> = None;
        let mut depth = 0usize;
        for line in text.lines() {
            let trimmed = line.trim();
            // Comments are skipped before any brace counting: a doc comment carrying an
            // unbalanced `{` would inflate the depth, the scan would stop collecting
            // variants, and the gate would then flag REAL variants as missing. A parser
            // that under-collects turns a guard into a false alarm.
            if trimmed.starts_with("//") {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("pub enum ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    current = Some(name);
                    depth = 0;
                    continue;
                }
            }
            if let Some(name) = current.clone() {
                depth += trimmed.matches('{').count();
                let first = trimmed
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect::<String>();
                if depth <= 1 && first.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                    variants.entry(name.clone()).or_default().insert(first);
                }
                depth = depth.saturating_sub(trimmed.matches('}').count());
                if trimmed == "}" && depth == 0 {
                    current = None;
                }
            }
        }
    }
    assert!(
        variants.len() >= 10,
        "found only {} enums - the scan has gone stale",
        variants.len()
    );

    // Only prose a consumer actually receives. `docs/` ships file-by-file rather than by
    // glob, and the one file left out declares itself unpublished - it is a design log, so it
    // names API that is proposed rather than built. Holding a roadmap to "this exists today"
    // would be wrong, and hardcoding its name here would be an exemption; reading the ship
    // list from Cargo.toml asks the question the gate actually means.
    let manifest = std::fs::read_to_string(root().join("Cargo.toml")).expect("Cargo.toml");
    let ships = |path: &Path| -> bool {
        let Ok(relative) = path.strip_prefix(root()) else {
            return true;
        };
        let relative = relative
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if !relative.starts_with("docs/") {
            return true; // examples/** and README.md ship wholesale
        }
        manifest.contains(&format!("\"{relative}\""))
    };

    let mut prose = Vec::new();
    files_with(&root().join("docs"), "md", &mut prose);
    files_with(&root().join("examples"), "md", &mut prose);
    prose.push(root().join("README.md"));
    prose.retain(|path| ships(path));
    assert!(prose.len() > 20, "found only {} prose files", prose.len());

    let mut wrong = Vec::new();
    let mut checked = 0usize;
    for path in &prose {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for (line_no, line) in text.lines().enumerate() {
            for (enum_name, known) in &variants {
                let needle = format!("{enum_name}::");
                let mut from = 0usize;
                while let Some(at) = line[from..].find(&needle) {
                    let absolute = from + at;
                    let start = absolute + needle.len();
                    // A word boundary, or `SessionError::` matches inside
                    // `GraphSessionError::` and the gate reports a real variant as missing
                    // under the wrong enum's name. Both of this crate's paired types collide
                    // that way: Turn/GraphTurn, SessionError/GraphSessionError.
                    let joined = line[..absolute]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    if joined {
                        from = start.max(absolute + 1);
                        continue;
                    }
                    let named: String = line[start..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    from = start.max(from + 1);
                    if named.is_empty()
                        || !named.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    {
                        continue; // an associated fn or const, not a variant
                    }
                    checked += 1;
                    if !known.contains(&named) {
                        wrong.push(format!(
                            "{}:{}  `{enum_name}::{named}` is not a variant of {enum_name}",
                            path.display(),
                            line_no + 1
                        ));
                    }
                }
            }
        }
    }

    assert!(
        checked >= 20,
        "only {checked} variant mentions found in the prose - the scan has gone stale"
    );
    assert!(
        wrong.is_empty(),
        "the documentation names variants that do not exist. A renamed variant living on in \
         prose is a paste that fails for somebody who did nothing wrong:\n  {}",
        wrong.join("\n  ")
    );
}

/// Every changelog section is one the file says it uses.
///
/// `CHANGELOG.md` opens by claiming it follows Keep a Changelog, which defines six section
/// names. It has drifted from that twice: a `### Documented` section appeared and was folded
/// back into **Fixed**, and `### Migration` and `### Known gap` are in the 0.3.0 release. The
/// latter two earn their place, one carries the before/after tables `STABILITY.md` §7 requires,
/// the other states what a release deliberately does not do, so the header note names them
/// rather than the sections being deleted.
///
/// Which makes the claim checkable, and that is the point: a format claim nothing enforces is
/// the same shape as any other unchecked claim, and this one had already stopped holding twice
/// before anybody noticed.
#[test]
fn every_changelog_section_is_one_the_format_note_declares() {
    const KEEP_A_CHANGELOG: &[&str] = &[
        "Added",
        "Changed",
        "Deprecated",
        "Removed",
        "Fixed",
        "Security",
    ];
    // The two this crate adds, both named in the note at the top of the file.
    const DECLARED_EXTRAS: &[&str] = &["Migration", "Known gap"];

    let changelog = read("CHANGELOG.md");

    // The note has to actually name them, or this gate and the file disagree about what is
    // allowed and the reader is the one who loses.
    for extra in DECLARED_EXTRAS {
        assert!(
            changelog.contains(&format!("`{extra}`")),
            "the header note must name `{extra}` as a section this file uses"
        );
    }

    let mut seen = 0usize;
    let mut unexpected = Vec::new();
    for (number, line) in changelog.lines().enumerate() {
        let Some(heading) = line.strip_prefix("### ") else {
            continue;
        };
        let heading = heading.trim();
        seen += 1;
        if !KEEP_A_CHANGELOG.contains(&heading) && !DECLARED_EXTRAS.contains(&heading) {
            unexpected.push(format!("CHANGELOG.md:{}  ### {heading}", number + 1));
        }
    }

    // The 1.0.0 entry alone carries Added, Security and Known gap, so fewer than three means
    // the heading match broke, not that the file shrank.
    assert!(
        seen >= 3,
        "found only {seen} sections - the scan has gone stale, not the file"
    );
    assert!(
        unexpected.is_empty(),
        "a changelog section outside the format this file claims. Fold it into one of {:?}, \
         or add it to the note at the top and to this list, deliberately, not by drifting:\n  {}",
        KEEP_A_CHANGELOG,
        unexpected.join("\n  ")
    );
}

/// A kernel module's docs cannot link into a module that a feature flag can remove.
///
/// `cargo doc --no-default-features` is a committed gate precisely because the default build
/// resolves a different link graph -- and it was failing, with thirty broken links across six
/// files, for long enough that nobody could say when it started. That is the shape of the
/// problem: the gate existed, ran a full rustdoc build to answer, and a red result looked
/// exactly like the many other things a long build prints.
///
/// So this asks the same question by reading the source, in milliseconds. It cannot replace
/// the rustdoc build -- that catches typos, renames and private-item links this never sees --
/// but it catches the one class that recurs, at a cost low enough that it runs every time.
///
/// The rule, stated once: **in a kernel module, name a gated item in backticks, not as a
/// link.** For a reader on the kernel-only build the item genuinely does not exist, so a
/// code span is not a degraded link, it is the accurate thing to write.
#[test]
fn no_kernel_module_links_into_a_feature_gated_one() {
    // Every module behind a `#[cfg(feature = ...)]` in lib.rs. Kept as a literal list rather
    // than parsed out of lib.rs: a list that derives itself from the thing it checks agrees
    // with it by construction, including when both are wrong.
    const GATED: &[&str] = &[
        "agentic_runner",
        "embedding",
        "eval",
        "extract",
        "graph",
        "ledger",
        "mcp",
        "memory",
        "provider",
        "record",
        "retriever",
        "runner",
        "tool",
    ];
    // The modules that compile with `--no-default-features`.
    const KERNEL: &[&str] = &[
        "bounds.rs",
        "content.rs",
        "context.rs",
        "message.rs",
        "prompt.rs",
        "protocol.rs",
        "secret.rs",
        "session.rs",
        "step.rs",
        "telemetry.rs",
        "template.rs",
    ];

    let mut offenders = Vec::new();
    for file in KERNEL {
        let text = read(&format!("src/{file}"));
        for (number, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("///") && !trimmed.starts_with("//!") {
                continue;
            }
            for module in GATED {
                let needle = format!("](crate::{module}::");
                let short = format!("](crate::{module})");
                if line.contains(&needle) || line.contains(&short) {
                    offenders.push(format!("  src/{file}:{}  -> crate::{module}", number + 1));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these kernel doc comments link into a module that `--no-default-features` removes, \
         so `cargo doc --no-default-features` cannot resolve them. Write the item in \
         backticks instead -- on that build it does not exist:\n{}",
        offenders.join("\n")
    );
}

/// If the prelude hands you a type, it hands you the types you need to CALL that type.
///
/// `use polarstrike_agentic::prelude::*` is the front door. A method on a prelude type whose
/// parameter or return type is NOT in the prelude makes that door need a footnote: the call
/// does not compile, and the fix is a second `use` into a module path the reader had no
/// reason to know.
///
/// Three of these were found by accident in one day, each while writing something else.
/// `ToolGate` and `GatedRun`, the human-in-the-loop types, were reachable only through
/// `runner::{..}`, which the `run_gated` doc example had to spell out. `ToolOutcome` is the
/// argument to one of `AgenticSession`'s two feed methods. Finding them by accident is not a
/// process, so this asks the whole question at once, from the committed public-API snapshot.
///
/// The sweep is a fixed point: exporting `IdempotencyStore` revealed that its own `reserve`
/// returns a `Reservation` nobody could name. Re-run until it reports nothing.
///
/// **This is not a rule that everything belongs in the prelude.** It is the narrower claim
/// that a *reachable* method must be *callable*. A type no exported signature mentions stays
/// where it is.
#[test]
fn the_prelude_exports_every_type_its_own_methods_require() {
    // A deliberate exception needs a reason on the line above it. Empty on purpose: every
    // type the sweep found was a real gap, and an empty list is the honest starting state.
    const EXCEPTIONS: &[&str] = &[];

    let api = read("api/public-api.txt");
    const CRATE: &str = "polarstrike_agentic::";
    const PRELUDE: &str = "polarstrike_agentic::prelude::";

    /// The identifier-and-`::` run starting at `from`, e.g. `graph::node::NodeContext`.
    fn path_at(text: &str, from: usize) -> &str {
        let rest = &text[from..];
        let end = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
            .unwrap_or(rest.len());
        &rest[..end]
    }

    /// The first segment that names a type rather than a module.
    fn type_of(path: &str) -> Option<&str> {
        path.split("::")
            .find(|seg| seg.chars().next().is_some_and(char::is_uppercase))
    }

    // ---- what the prelude re-exports
    let mut prelude: Vec<String> = Vec::new();
    for line in api.lines() {
        let mut at = 0;
        while let Some(hit) = line[at..].find(PRELUDE) {
            let start = at + hit + PRELUDE.len();
            let name = path_at(line, start);
            if let Some(name) = name.split("::").next()
                && name.chars().next().is_some_and(char::is_uppercase)
            {
                prelude.push(name.to_string());
            }
            at = start;
        }
    }
    assert!(
        prelude.len() > 50,
        "parsed {} prelude names out of api/public-api.txt, which cannot be right, the \
         snapshot format changed and this gate is now asking nothing",
        prelude.len()
    );

    // ---- every public fn hanging off a type
    let mut missing: Vec<String> = Vec::new();
    for line in api.lines() {
        let Some(rest) = line
            .strip_prefix("pub fn ")
            .or_else(|| line.strip_prefix("pub async fn "))
        else {
            continue;
        };
        let Some(path) = rest.strip_prefix(CRATE) else {
            continue;
        };
        let head = &path[..path.find('(').unwrap_or(path.len())];
        let mut segments: Vec<&str> = head.split("::").collect();
        segments.pop(); // the method name
        let Some(owner) = segments.last() else {
            continue;
        };
        let owner = &owner[..owner.find('<').unwrap_or(owner.len())];
        if !prelude.iter().any(|p| p == owner) {
            continue; // the front door never hands this type out
        }

        // ---- crate types this signature forces the caller to name
        let mut at = 0;
        while let Some(hit) = line[at..].find(CRATE) {
            let start = at + hit + CRATE.len();
            at = start;
            let path = path_at(line, start);
            if path.starts_with("prelude") {
                continue;
            }
            let Some(name) = type_of(path) else { continue };
            if name == owner || prelude.iter().any(|p| p == name) || EXCEPTIONS.contains(&name) {
                continue;
            }
            let entry = format!("  {name:24} named by {owner}, reachable only as {path}");
            if !missing.contains(&entry) {
                missing.push(entry);
            }
        }
    }

    missing.sort();
    assert!(
        missing.is_empty(),
        "the prelude hands out types whose own methods it cannot call, each of these needs \
         a second `use` into a module path the reader had no reason to know. Add them to the \
         prelude, or add a reasoned exception:\n{}",
        missing.join("\n")
    );
}

/// A doc link followed by a second copy of its own target renders the target as prose.
///
/// `[`StepRecord`](crate::step::StepRecord)(crate::step::StepRecord)` is a *valid* intra-doc
/// link with a stray `(path)` after it. Every rustdoc build resolves it and says nothing,
/// because nothing is broken, the reader just gets `StepRecord(crate::step::StepRecord)` on
/// the page. Three of these were shipped, in `graph::session` and `runner`, and the only
/// reason they were noticed is that someone happened to read the surrounding paragraph.
///
/// It is the shape a careless search-and-replace across doc comments produces, which is
/// exactly the operation nobody re-reads afterwards.
#[test]
fn no_doc_link_is_followed_by_a_stray_copy_of_its_target() {
    // Walk src/ rather than listing files: a hand-kept list of sources is the thing that
    // goes stale first, and it would go stale silently in a test whose whole job is
    // noticing stale things.
    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);
    assert!(
        sources.len() > 20,
        "found {} rust sources under src/, which cannot be right",
        sources.len()
    );

    let mut offenders = Vec::new();
    for path in sources {
        let file = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .display()
            .to_string()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&path).expect("a readable source");
        for (number, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("///") && !trimmed.starts_with("//!") {
                continue;
            }
            // Find `](` … `)` and ask whether another `(crate::` starts immediately after.
            let mut at = 0;
            while let Some(hit) = line[at..].find("](") {
                let open = at + hit + 2;
                let Some(close) = line[open..].find(')') else {
                    break;
                };
                let after = open + close + 1;
                at = after;
                if line[after..].starts_with("(crate::") || line[after..].starts_with("(std::") {
                    offenders.push(format!(
                        "  {file}:{}  {}",
                        number + 1,
                        line.trim().chars().take(96).collect::<String>()
                    ));
                    break;
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a doc link is followed by a stray copy of its target, which renders the path as \
         prose. Every rustdoc build resolves these and reports nothing:\n{}",
        offenders.join("\n")
    );
}

/// A wrapper around a trait must answer every method that trait defaults.
///
/// A default is written for an *implementor* and is usually a lie for a *decorator*. The
/// implementor says "I have no native tools"; the decorator says it while wrapping something
/// that does. Nothing fails to compile, nothing is unsafe, and the wrapper reports the
/// default's answer instead of the wrapped one.
///
/// This crate has shipped it twice. `FallbackProvider::chat_streamed` was missing, so a
/// fallback chain silently turned every streamed run into a non-streamed one. The `Node`
/// decorators inherited `run_metered`, so a decorated node reported **zero spend** to the
/// graph's money ceilings.
///
/// A wrapper is recognised two ways, because this crate writes them two ways: by a `dyn
/// Trait` field (`FallbackProvider`, `RetryNode`) and by a generic bound in the impl head
/// (`impl<P: Provider> Provider for RetryProvider<P>`). Looking only for `dyn` found three of
/// seven, the arithmetic sanity check below is what said so.
///
/// The defaulted-method list is read out of the trait, never hand-listed. A hand-listed set
/// agrees with the trait only until someone adds a default, which is precisely the event this
/// exists to catch.
#[test]
fn every_wrapper_answers_the_methods_its_trait_defaults() {
    // (wrapper, trait, method) => why inheriting the default is right here.
    const EXCEPTIONS: &[(&str, &str, &str, &str)] = &[(
        "FallbackProvider",
        "Provider",
        "id",
        "the chain claims no transport id of its own. `mark_failed` does not touch \
         `last_served`, so forwarding would name whoever last SUCCEEDED after a chain that \
         failed end to end, and a confidently wrong transport name in telemetry is worse \
         than an absent one. Asserted by \
         fallback::tests::a_fallback_reply_names_the_chain_member_that_actually_served",
    )];

    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// The balanced-brace body starting at the `{` at or after `from`.
    ///
    /// Comment lines are skipped while counting. A doc comment holding an unbalanced `{`, a
    /// JSON example, and this crate's docs are full of them, would otherwise run the scan
    /// off the end of the item and swallow whatever follows.
    fn body_after(text: &str, from: usize) -> Option<&str> {
        let open = from + text[from..].find('{')?;
        let mut depth = 0usize;
        let mut in_comment = false;
        let mut at_line_start = true;
        for (offset, ch) in text[open..].char_indices() {
            if ch == '\n' {
                in_comment = false;
                at_line_start = true;
                continue;
            }
            if at_line_start && !ch.is_whitespace() {
                at_line_start = false;
                in_comment = text[open + offset..].starts_with("//");
            }
            if in_comment {
                continue;
            }
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&text[open + 1..open + offset]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Names this body defines with a body of their own (`fn x(..) .. {`), not merely
    /// declares (`fn x(..);`).
    fn methods_with_bodies(body: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut at = 0;
        while let Some(hit) = body[at..].find("fn ") {
            let start = at + hit + 3;
            at = start;
            let name: String = body[start..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                continue;
            }
            let rest = &body[start + name.len()..];
            let Some(paren) = rest.find('(') else {
                continue;
            };
            if rest[..paren].contains('\n') {
                continue;
            }
            let mut depth = 0usize;
            let mut close = None;
            for (offset, ch) in rest[paren..].char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(paren + offset + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(close) = close else { continue };
            let tail = &rest[close..];
            let has_body = match (tail.find('{'), tail.find(';')) {
                (Some(brace), Some(semi)) => brace < semi,
                (Some(_), None) => true,
                _ => false,
            };
            if has_body && !found.contains(&name) {
                found.push(name);
            }
        }
        found
    }

    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);
    let texts: Vec<(String, String)> = sources
        .iter()
        .map(|path| {
            (
                path.strip_prefix(root())
                    .unwrap_or(path)
                    .display()
                    .to_string()
                    .replace('\\', "/"),
                std::fs::read_to_string(path).expect("a readable source"),
            )
        })
        .collect();

    // ---- every trait that defaults anything
    let mut defaults: Vec<(String, Vec<String>)> = Vec::new();
    for (_, text) in &texts {
        let mut at = 0;
        while let Some(hit) = text[at..].find("pub trait ") {
            let start = at + hit + "pub trait ".len();
            at = start;
            let name: String = text[start..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(body) = body_after(text, start) else {
                continue;
            };
            let defaulted = methods_with_bodies(body);
            if !defaulted.is_empty() {
                defaults.push((name, defaulted));
            }
        }
    }
    assert!(
        defaults.len() >= 5,
        "found only {} traits with defaulted methods, the scan broke and this gate is now \
         asking nothing",
        defaults.len()
    );

    // ---- every `impl Trait for Type`, and whether Type wraps Trait
    let mut offenders = Vec::new();
    let mut wrappers: Vec<String> = Vec::new();
    for (file, text) in &texts {
        let mut at = 0;
        while let Some(hit) = text[at..].find("impl") {
            let here = at + hit;
            at = here + 4;
            let Some(brace) = text[here..].find('{').map(|i| here + i) else {
                break;
            };
            let head = &text[here..brace];
            let Some(for_at) = head.find(" for ") else {
                continue;
            };
            // Whole names on both sides. `head.contains(" Tool")` is true of `impl Default
            // for ToolRegistry`, which made a registry, a COLLECTION of `dyn Tool`, not a
            // wrapper of one, look like a decorator missing five methods.
            let before = &head[..for_at];
            let named = before
                .rsplit(|c: char| c.is_whitespace() || c == '>')
                .find(|piece| !piece.is_empty())
                .unwrap_or_default();
            let named = &named[..named.find('<').unwrap_or(named.len())];
            let ty: String = head[for_at + 5..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some((_, defaulted)) = defaults.iter().find(|(name, _)| name == named) else {
                continue;
            };

            // Wrapper, either way this crate writes one: a generic bound on the impl, or a
            // `dyn Trait` field on the struct.
            let bound = before.contains(&format!(": {named}"))
                || before.contains(&format!("+ {named}"))
                || before.contains(&format!(": {named}<"));
            let holds_dyn = texts.iter().any(|(_, other)| {
                let Some(at) = other.find(&format!("pub struct {ty}")) else {
                    return false;
                };
                body_after(other, at).is_some_and(|fields| fields.contains(&format!("dyn {named}")))
            });
            if !bound && !holds_dyn {
                continue;
            }
            let Some(impl_body) = body_after(text, here) else {
                continue;
            };
            wrappers.push(format!("{ty} as {named}"));
            let answered = methods_with_bodies(impl_body);
            for method in defaulted {
                if answered.contains(method)
                    || EXCEPTIONS
                        .iter()
                        .any(|(w, t, m, _)| w == &ty && *t == named && m == method)
                {
                    continue;
                }
                offenders.push(format!(
                    "  {file}: {ty} wraps a {named} but inherits `{named}::{method}`, it \
                     will answer for itself instead of for what it wraps"
                ));
            }
        }
    }
    wrappers.sort();
    wrappers.dedup();
    assert!(
        wrappers.len() >= 6,
        "found only {} wrappers ({:?}), the scan broke. Looking only for a `dyn Trait` field \
         once found three of seven, because most of the provider decorators are generic.",
        wrappers.len(),
        wrappers
    );
    assert!(
        offenders.is_empty(),
        "a wrapper inherits a trait default written for an implementor. Forward it to the \
         wrapped value, or add it to EXCEPTIONS with the reason:\n{}",
        offenders.join("\n")
    );
}

/// Every public type that serializes is named by the file that pins serialized shapes.
///
/// `STABILITY.md` §2 calls serialized data "the promise that matters most", and it is the one
/// promise a Rust signature cannot express: renaming a field leaves the API identical, every
/// build green, and every stored row unreadable. `tests/wire_compatibility.rs` exists for
/// that, but a file of hand-written pins is a table, and a table that lists a subset passes
/// perfectly. This crate has been bitten by exactly that shape before, with four of seven
/// stop reasons listed.
///
/// The sweep found three unnamed: `Fence`, `RetrievalFilter`, and `ToolCall`, which rides
/// inside every checkpoint parked mid-batch, the state a human-in-the-loop suspension sits in
/// while somebody decides. It was *incidentally* pinned by a historical-compatibility
/// fixture, and incidental is not stated: rewriting that fixture would have taken the pin
/// with it.
///
/// Naming a type is a weak check. It does not prove the pin is any good. It is the strongest
/// one available cheaply, and it fails in the right direction: a new serializable type cannot
/// arrive unnoticed.
#[test]
fn every_serializable_public_type_is_named_by_the_wire_test() {
    // A type here does not reach a consumer's storage. Each needs a reason.
    const EXCEPTIONS: &[(&str, &str)] = &[];

    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);

    let wire = read("tests/wire_compatibility.rs");

    let mut found = 0usize;
    let mut unnamed = Vec::new();
    for path in sources {
        let text = std::fs::read_to_string(&path).expect("a readable source");
        let file = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .display()
            .to_string()
            .replace('\\', "/");
        let lines: Vec<&str> = text.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if !line.contains("derive(") || !line.contains("Serialize") {
                continue;
            }
            // The item this derive is attached to, past any further attributes.
            let Some(item) = lines[index + 1..]
                .iter()
                .take(8)
                .map(|l| l.trim_start())
                .find(|l| l.starts_with("pub struct ") || l.starts_with("pub enum "))
            else {
                continue;
            };
            let name: String = item
                .trim_start_matches("pub struct ")
                .trim_start_matches("pub enum ")
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                continue;
            }
            found += 1;
            if !names(&wire, &name) && !EXCEPTIONS.iter().any(|(ty, _)| *ty == name) {
                let entry = format!("  {name:24} {file}");
                if !unnamed.contains(&entry) {
                    unnamed.push(entry);
                }
            }
        }
    }
    assert!(
        found >= 15,
        "found only {found} public serializable types, the scan broke and this gate is now \
         asking nothing"
    );
    unnamed.sort();
    assert!(
        unnamed.is_empty(),
        "these public types serialize, so their field names are a wire contract that lands in \
         consumers' storage, and tests/wire_compatibility.rs never names them. Pin the shape, \
         or add a reasoned exception:\n{}",
        unnamed.join("\n")
    );
}

/// Every `tokio::` module the library uses is a feature this crate actually asks for.
///
/// `tokio` is modular: `tokio::sync` exists only under the `sync` feature. The manifest asked
/// for `["time"]` while `provider/rate_limit.rs` used `tokio::sync::Mutex`, and it built
/// anyway, another crate in the graph enabled `sync`, and Cargo unifies features across the
/// whole graph, so the module was simply *there*.
///
/// That is a build that works by coincidence. `reqwest` is declared here with
/// `default-features = false`; the day its feature set changes, or a consumer resolves a
/// different graph, the coincidence stops and this crate stops compiling, for a reason
/// nothing in its own manifest explains. Nothing warns, because from the compiler's side
/// there is no error to report until the day there is.
///
/// Test code is out of scope: `[dev-dependencies]` declares its own tokio with `net`,
/// `macros` and the rest, and that declaration is honest.
#[test]
fn every_tokio_module_the_library_uses_is_a_declared_feature() {
    // What the manifest asks for, from the optional dependency the `client` feature turns on.
    let manifest = read("Cargo.toml");

    /// The first `features = [ ... ]` list in `text`, which may span lines.
    fn features_in(text: &str) -> Vec<String> {
        let Some(open) = text.find("features = [").map(|i| i + "features = [".len()) else {
            return Vec::new();
        };
        let Some(end) = text[open..].find(']') else {
            return Vec::new();
        };
        text[open..open + end]
            .split(',')
            .map(|piece| piece.trim().trim_matches('"').trim().to_string())
            .filter(|piece| !piece.is_empty())
            .collect()
    }

    /// The optional `tokio` dependency's features, from either manifest shape.
    ///
    /// The repository writes it as one inline table. `cargo package` rewrites every inline
    /// table into its own `[dependencies.tokio]` section, so the manifest inside the
    /// published `.crate` never matches the inline form -- and this gate, which reads
    /// `Cargo.toml` as text, panicked there while the repository stayed green. A crate whose
    /// own suite fails the moment somebody downloads it is a poor first impression for a
    /// library that argues about rigor, and nothing here could have seen it: the packaged
    /// artifact is a different file from the one every test was written against.
    fn optional_tokio_features(manifest: &str) -> Vec<String> {
        if let Some(line) = manifest
            .lines()
            .find(|line| line.starts_with("tokio = ") && line.contains("optional = true"))
        {
            return features_in(line);
        }
        let Some(at) = manifest.find("\n[dependencies.tokio]") else {
            return Vec::new();
        };
        let body = &manifest[at + 1..];
        let end = body[1..].find("\n[").map_or(body.len(), |i| i + 1);
        let section = &body[..end];
        if section.contains("optional = true") {
            return features_in(section);
        }
        Vec::new()
    }

    let declared = optional_tokio_features(&manifest);
    assert!(
        !declared.is_empty(),
        "parsed no tokio features out of Cargo.toml, the manifest format changed and this \
         gate is now asking nothing"
    );

    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);

    let mut undeclared = Vec::new();
    let mut seen = 0usize;
    for path in sources {
        let text = std::fs::read_to_string(&path).expect("a readable source");
        let file = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .display()
            .to_string()
            .replace('\\', "/");
        // Everything from the first `#[cfg(test)]` on is test code, which builds against
        // `[dev-dependencies]`.
        let library = match text.find("#[cfg(test)]") {
            Some(cut) => &text[..cut],
            None => &text[..],
        };
        let mut at = 0;
        while let Some(hit) = library[at..].find("tokio::") {
            let start = at + hit + "tokio::".len();
            at = start;
            // A doc EXAMPLE is not library code. `assemble`'s example shows a
            // `tokio::select!` between the run and a shutdown signal, which is the whole
            // point of that method, and doctests compile against `[dev-dependencies]`,
            // where `macros` is declared honestly. Reading the example as a library use
            // would demand the library ask for a feature it does not use.
            let line_start = library[..start].rfind('\n').map_or(0, |at| at + 1);
            let line = library[line_start..].trim_start();
            if line.starts_with("///") || line.starts_with("//!") || line.starts_with("//") {
                continue;
            }
            let module: String = library[start..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if module.is_empty() {
                continue;
            }
            seen += 1;
            // `tokio::spawn` and friends are free functions, not modules; the feature they
            // need is `rt`, which the library does not use outside tests.
            if declared.contains(&module) {
                continue;
            }
            let line = library[..start].matches('\n').count() + 1;
            let entry = format!(
                "  {file}:{line}  uses `tokio::{module}`, and Cargo.toml declares {declared:?}"
            );
            if !undeclared.contains(&entry) {
                undeclared.push(entry);
            }
        }
    }
    assert!(
        seen >= 5,
        "found only {seen} `tokio::` uses in library code, the scan broke"
    );
    assert!(
        undeclared.is_empty(),
        "the library uses a tokio module this crate never asked for. It builds only while \
         something else in the dependency graph happens to enable it:\n{}",
        undeclared.join("\n")
    );
}

/// A `Type::method` named in a source doc comment is a real path, not a plausible one.
///
/// rustdoc checks intra-doc *links*. It checks nothing inside backticks, and this crate has
/// a standing reason to write API paths in backticks rather than link them: a kernel module
/// cannot link into a `client`-gated one, so thirty such references were demoted from links
/// to code spans. Demoting a link moves it out of rustdoc's reach. This is what replaces it.
///
/// It found three on the first run, and one was a defect rather than a slip:
/// `Provider::with_native_tools` **does not exist**. It is inherent on each concrete adapter,
/// not a trait method, so a `&dyn Provider` has no such call, and the passage naming it is
/// the one explaining a misconfiguration that "nothing about looks like an error", so the fix
/// instruction was itself wrong. The other two named private helpers (`Runner::persist`,
/// `AgenticSession::elapsed`) from public documentation, which sends a reader looking for
/// something they cannot call.
///
/// Only paths into a **public type of this crate** are checked, and only the method half is
/// required to exist: `Arc::clone` and `serde_json::Value::get` are someone else's, and a
/// private type is nobody's business.
#[test]
fn no_source_doc_names_an_api_path_that_does_not_exist() {
    let exposed = type_method_pairs(&read("api/public-api.txt"));
    assert!(
        exposed.len() > 100,
        "parsed only {} pairs from api/public-api.txt, the matcher has gone stale, and a \
         matcher that finds nothing passes this test while checking nothing",
        exposed.len()
    );
    let known_types: BTreeSet<&String> = exposed.iter().map(|(name, _)| name).collect();

    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);

    // Doc comments only. Ordinary code is full of `Type::method` calls, including private
    // ones that are perfectly correct where they are written, reading those would make this
    // a gate against the code rather than against the documentation.
    let mut docs = String::new();
    let mut lines_seen = 0usize;
    for path in &sources {
        for line in std::fs::read_to_string(path)
            .expect("a readable source")
            .lines()
        {
            let trimmed = line.trim_start();
            if trimmed.starts_with("///") || trimmed.starts_with("//!") {
                docs.push_str(line);
                docs.push('\n');
                lines_seen += 1;
            }
        }
    }
    assert!(
        lines_seen > 1_000,
        "collected only {lines_seen} doc-comment lines from src/, the scan broke"
    );

    let dangling: Vec<String> = type_method_pairs(&docs)
        .into_iter()
        .filter(|(name, _)| known_types.contains(name))
        .filter(|pair| !exposed.contains(pair))
        .map(|(name, method)| format!("{name}::{method}"))
        .collect();
    assert!(
        dangling.is_empty(),
        "source doc comments name API paths that are not in api/public-api.txt: {dangling:?} \
, the path was renamed, it is private and should not be named as API, or the \
         baseline needs regenerating"
    );
}

/// The provider decorators: the file each lives in, and the `impl` header that wraps another
/// provider.
///
/// ONE home, because two gates read it. A list that drifts between them is a file neither
/// checks: the forwarding gate would stop asking a decorator to forward, and the obligations
/// gate would start asking it to refuse attachments it never sees.
const PROVIDER_DECORATORS: &[(&str, &str)] = &[
    (
        "src/provider/retry.rs",
        "impl<P: Provider> Provider for RetryProvider<P>",
    ),
    (
        "src/provider/cache.rs",
        "impl<P: Provider> Provider for CachedProvider<P>",
    ),
    (
        "src/provider/rate_limit.rs",
        "impl<P: Provider> Provider for RateLimitedProvider<P>",
    ),
    (
        "src/provider/fallback.rs",
        "impl Provider for FallbackProvider",
    ),
];

/// No adapter selects the model's answer by "carries a `text` field".
///
/// The defect this exists for shipped twice, in two adapters, and neither looked wrong.
/// A vendor's content array is **polymorphic**, Anthropic documents sixteen block types in
/// `content`, Gemini's `Part` has a whole union plus a non-union `thought` flag, and the
/// entry the array happens to hold is identified by what the vendor *calls* it, never by which
/// keys it carries. Both adapters collected every entry with a `text` key, which is a contract
/// wider than the wire has, and the first thing each would admit was the model's private
/// reasoning: `thinking` on one, `"thought": true` on the other.
///
/// Gemini's was live, not hypothetical. `thought` is non-union, so a thought summary **is** a
/// text part, and the request builder names `thinkingConfig` as the worked example of the
/// crate's own escape hatch, turning thinking on the supported way was the way to leak it.
///
/// Seven instances were fixed and baited. That leaves the *class* ungated: a fifth adapter, or
/// a new block type on an existing one, repeats it with nothing objecting. So the shape is
/// checked rather than the instances, an extraction of `text` out of a vendor array must have
/// a discriminating `filter` in the same chain, whatever that filter keys on.
///
/// Scoped to `text` deliberately, and the narrowness is the point rather than an oversight:
/// it is the one field name every vendor uses for the answer, it is the field both defects
/// turned on, and widening it to "any content-ish key" needs a list of key names that would go
/// stale on the next vendor, the kind of list this file has twice decided not to keep.
#[test]
fn no_adapter_selects_answer_text_by_field_presence_alone() {
    let mut selections = 0usize;
    let mut undiscriminated: Vec<String> = Vec::new();

    let dir = root().join("src").join("provider");
    for entry in std::fs::read_dir(&dir).expect("the provider directory") {
        let path = entry.expect("a directory entry").path();
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let source = shipping_half(&std::fs::read_to_string(&path).expect("a readable adapter"));
        let shown = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .display()
            .to_string();
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            // An extraction of the answer field out of an array element.
            if !(trimmed.contains(".filter_map(") && trimmed.contains(r#".get("text")"#)) {
                continue;
            }
            selections += 1;
            // The discriminator sits in the same chain, immediately above: a `filter` that
            // asks what the vendor called this entry. Looking back a few lines rather than
            // parsing the expression, because the chain is written one call per line here and
            // a parser would be the more fragile of the two.
            let guarded = lines[index.saturating_sub(3)..index]
                .iter()
                .any(|above| above.trim_start().starts_with(".filter("));
            if !guarded {
                undiscriminated.push(format!("{shown}:{}: {}", index + 1, trimmed));
            }
        }
    }

    // A scan that selects nothing passes, and would look exactly like a crate whose adapters
    // are all careful. Both known extractions are guarded today; if this ever reads zero, the
    // scan broke rather than the adapters improving.
    assert!(
        selections >= 2,
        "the scan found {selections} answer-text extractions across the adapters. That is \
         the scan going stale, not the wires getting simpler"
    );
    assert!(
        undiscriminated.is_empty(),
        "these select the model's answer by which entries carry a `text` key, not by what the \
         vendor called them. A vendor's content array is polymorphic, and the first thing that \
         admits is the model's private reasoning: {undiscriminated:?}"
    );
}

/// Every door of every provider wire meets each obligation, or is a decorator that forwards.
///
/// Three things have to be done separately by every adapter, because each builds its own
/// request and reads its own response, and separately by each of its two DOORS, because
/// `chat` and `chat_streamed` build different bodies and read different responses.
///
/// The previous version asked the question of the FILE. A wire that guards `chat` and forgets
/// `chat_streamed` passed it, because the marker was present somewhere in the file, and that
/// is the hole a per-file check cannot see however carefully it is written. Each door is now
/// asked on its own path, and may not borrow the other door's guard: `anthropic`'s streaming
/// door degrades to `self.chat(..)` when native tools make the deltas fragmentary, so
/// following that call would report the streaming path guarded on the strength of a branch it
/// does not take.
///
/// Two smaller changes came with it. A decorator is named in `PROVIDER_DECORATORS` rather than
/// inferred from call text, the old inference needed two special-case strips (`self.chat(`,
/// `self.chat_streamed(`) to stop an adapter's own degradation from reading as a forward, and
/// the next spelling would have needed a third. Being a decorator is a structural fact about
/// holding another provider, which reading call sites only ever approximates.
///
/// And the floor counts CHECKS rather than files. The old one counted files seen, including
/// the ones it went on to skip, so it stood at 9 while five files were asked and one of those
/// was `mod.rs`, which defines all three markers and satisfies any check for them. A floor
/// that cannot fall when the work stops happening is not a floor.

#[test]
fn every_provider_door_meets_its_obligations_or_forwards() {
    /// (marker, what its absence costs).
    const OBLIGATIONS: &[(&str, &str)] = &[
        (
            "check_attachments",
            "an image or a PDF could ride into a TRUSTED role on this wire",
        ),
        (
            "served_by",
            "the round is recorded with no provider and no model, so a fallback chain or a \
             gateway remap misattributes both the cost and the behaviour",
        ),
        (
            "MAX_RESPONSE_BYTES",
            "an endpoint, or anything that can answer as one, could return a body this \
             process reads without bound",
        ),
    ];
    /// Both entry points on `Provider`. A wire that guards one and forgets the other is a
    /// wire with a hole, and the hole is on whichever path production happens to take.
    const DOORS: &[&str] = &["chat", "chat_streamed"];

    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src").join("provider"), &mut sources);
    assert!(
        sources.len() >= 6,
        "found {} files under src/provider, the scan broke",
        sources.len()
    );

    let decorator_files: BTreeSet<&str> = PROVIDER_DECORATORS.iter().map(|(f, _)| *f).collect();
    let mut owed = Vec::new();
    let mut asked = 0usize;
    let mut adapters = 0usize;
    let mut unaccounted = Vec::new();
    for path in sources {
        let file = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .display()
            .to_string()
            .replace('\\', "/");
        if !library_half(&file).contains("async fn chat(") {
            continue;
        }
        // `mod.rs` declares the trait and owns the shared helpers the obligations ARE. It is
        // the one file that names all three without being a wire.
        if file.ends_with("provider/mod.rs") || decorator_files.contains(file.as_str()) {
            continue;
        }
        adapters += 1;
        let bodies = fn_bodies_in(&file);
        let mut has_a_door = false;
        for door in DOORS {
            if !bodies.contains_key(*door) {
                continue;
            }
            has_a_door = true;
            for (marker, cost) in OBLIGATIONS {
                asked += 1;
                let forbidden: BTreeSet<&str> = DOORS
                    .iter()
                    .copied()
                    .filter(|other| other != door)
                    .collect();
                if !reaches(&bodies, door, marker, &forbidden) {
                    owed.push(format!(
                        "  {file} :: {door}\n      missing `{marker}`, {cost}"
                    ));
                }
            }
        }
        if !has_a_door {
            unaccounted.push(file);
        }
    }

    assert!(
        unaccounted.is_empty(),
        "these files declare `async fn chat(` but the body scan found no door in them, so \
         nothing was asked of them: {unaccounted:?}"
    );
    assert!(
        adapters >= 4,
        "only {adapters} adapters found, either the decorator list swallowed one, or the \
         scan broke. A gate that classifies every wire as somebody else's problem asks \
         nothing and passes."
    );
    assert!(
        asked >= 20,
        "only {asked} (adapter, door, obligation) checks performed. This counts CHECKS, not \
         files: the version of this test that counted files reported 9 while asking nothing."
    );
    assert!(
        owed.is_empty(),
        "a provider door owes each of these and forwards to nobody:\n{}",
        owed.join("\n")
    );
}

/// The security model counts its own defences in prose, and nothing read the prose.
///
/// `docs/security-model.md` lists the defences as a numbered list, and then says how many of
/// them the proving harness holds down: *"Fourteen of the sixteen above are covered that way.
/// Two are not, and the reason is worth stating, because an absence in that list otherwise
/// reads as a gap."* Both halves are load-bearing, the second sentence exists so that a
/// reader who counts the baits and finds two missing does not conclude the crate is lying.
///
/// A seventeenth defence added to the list leaves all three numbers stale, and the paragraph
/// still reads as though every defence were accounted for. That is this crate's most familiar
/// shape: a table that lists a subset passes perfectly, and the prose around it goes on
/// asserting completeness it no longer has.
///
/// So the three spelled numbers are checked against the two structural facts: how many
/// defences the list actually has, and how many the enforcement section actually exempts.
/// It does NOT check that the other fourteen each have a bait, no mapping from a defence
/// number to a bait exists, and inventing a hand-written one here would be the same defect
/// one level up. What it checks is that the arithmetic cannot go quietly stale.
#[test]
fn the_security_model_counts_its_own_defences_correctly() {
    /// The spelled forms that appear in this paragraph, and any a future edit might reach for.
    const WORDS: &[(&str, usize)] = &[
        ("one", 1),
        ("two", 2),
        ("three", 3),
        ("four", 4),
        ("five", 5),
        ("six", 6),
        ("seven", 7),
        ("eight", 8),
        ("nine", 9),
        ("ten", 10),
        ("eleven", 11),
        ("twelve", 12),
        ("thirteen", 13),
        ("fourteen", 14),
        ("fifteen", 15),
        ("sixteen", 16),
        ("seventeen", 17),
        ("eighteen", 18),
        ("nineteen", 19),
        ("twenty", 20),
    ];
    fn spelled(word: &str) -> Option<usize> {
        let lower = word.to_ascii_lowercase();
        WORDS
            .iter()
            .find(|(name, _)| *name == lower)
            .map(|(_, value)| *value)
    }

    let doc = read("docs/security-model.md");
    fn section<'a>(doc: &'a str, heading: &str) -> &'a str {
        let start = doc
            .find(heading)
            .unwrap_or_else(|| panic!("{heading} is gone from docs/security-model.md"))
            + heading.len();
        let rest = &doc[start..];
        match rest.find("\n## ") {
            Some(end) => &rest[..end],
            None => rest,
        }
    }

    // Structural fact one: how many defences the list has.
    let listed = section(&doc, "## The defenses, layer by layer")
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with(|c: char| c.is_ascii_digit())
                && trimmed.contains(". **")
                && line.starts_with(|c: char| c.is_ascii_digit())
        })
        .count();
    assert!(
        listed >= 10,
        "found only {listed} numbered defences, the list scan broke, and a scan that finds \
         nothing agrees with any number the prose cares to state"
    );

    // Structural fact two: how many the enforcement section exempts from having a bait.
    let enforcement = section(&doc, "## How each defence is enforced");
    let exempted = enforcement
        .lines()
        .filter(|line| {
            line.starts_with("- **")
                && line
                    .trim_start_matches("- **")
                    .starts_with(|c: char| c.is_ascii_digit())
        })
        .count();
    // Zero is now the right answer: both structural defences gained a bait, so nothing is
    // exempt. The count still matters -- re-introducing an exemption without changing the
    // sentence above makes the arithmetic disagree, which is the whole mechanism.

    // The claim: "<N> of the <M> above are covered that way. <K> are not"
    let sentence = enforcement
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(6)
        .find(|window| window[1] == "of" && window[2] == "the" && window[4] == "above")
        .map(|window| (window[0].to_string(), window[3].to_string()))
        .expect(
            "the enforcement section no longer says \"<N> of the <M> above\", the sentence \
             this test reads was reworded, so reword the test with it rather than deleting it",
        );
    let covered = spelled(&sentence.0)
        .unwrap_or_else(|| panic!("`{}` is not a number word this test knows", sentence.0));
    let total = spelled(&sentence.1)
        .unwrap_or_else(|| panic!("`{}` is not a number word this test knows", sentence.1));

    assert_eq!(
        total, listed,
        "the security model says there are {total} defences and lists {listed}"
    );
    assert_eq!(
        covered,
        listed - exempted,
        "the security model claims {covered} defences are held down by a bait, but it lists \
         {listed} and exempts {exempted} of them, which is {}",
        listed - exempted
    );

    // The count has a second home, and a number with two homes has two chances to be wrong.
    // `workflows.md` calls marker scanning "two of the sixteen defences" while explaining
    // what a graph node could not reach -- a sentence with nothing to do with the list it is
    // counting, which is exactly why nobody would think to update it.
    let mut sources = vec![root().join("README.md")];
    for entry in std::fs::read_dir(root().join("docs")).expect("docs/ exists") {
        let path = entry.expect("a directory entry").path();
        if path.extension().is_some_and(|e| e == "md") {
            sources.push(path);
        }
    }
    let mut disagreeing = Vec::new();
    let mut mentions = 0usize;
    for path in sources {
        let name = path
            .file_name()
            .expect("a file name")
            .to_string_lossy()
            .to_string();
        let text = std::fs::read_to_string(&path).expect("a readable document");
        let words: Vec<&str> = text.split_whitespace().collect();
        for pair in words.windows(2) {
            let noun = pair[1].trim_end_matches([',', '.', ';', ':', '*']);
            if !noun.eq_ignore_ascii_case("defences") && !noun.eq_ignore_ascii_case("defenses") {
                continue;
            }
            let Some(stated) = spelled(pair[0]) else {
                continue;
            };
            mentions += 1;
            if stated != listed {
                disagreeing.push(format!(
                    "  {name} says {stated} {noun}; the list has {listed}"
                ));
            }
        }
    }
    // A scan that matches nothing agrees with every number, so say how many it found.
    // There is one today: `workflows.md`. If a rewording drops it this fails rather than
    // going quiet, and a quiet version of this check reads exactly like a correct one.
    assert!(
        mentions >= 1,
        "no document states the defence count in words any more - the scan broke, or the phrasing moved and this check went silent"
    );
    assert!(
        disagreeing.is_empty(),
        "a spelled number directly before \"defences\" is read as a claim about the whole set, so write a subset as \"the pair\" or \"both\" rather than \"the two defences\". These disagree with the list:{}{}",
        "\n",
        disagreeing.join("\n")
    );
}

/// The security invariants file is divided into numbered sections, and the numbers run.
///
/// This exists because the number was got wrong the first time it was tried: a section added
/// to the end was numbered 13 over a file whose sections ran 1 to 7, and nothing objected,
/// not the compiler, not clippy, not the suite. A gap in a numbered list is the cheapest
/// possible signal that something was inserted without reading what it was joining, and this
/// crate's whole argument is that the cheap signals are the ones worth wiring up.
///
/// It checks the numbers, not the content. A section whose heading lies about what is under
/// it is a different problem and this does not pretend to catch it.
#[test]
fn the_security_invariants_sections_are_numbered_without_gaps() {
    let numbers: Vec<usize> = read("tests/security_invariants.rs")
        .lines()
        .filter_map(|line| line.strip_prefix("// "))
        .filter_map(|rest| rest.split_once(". "))
        .filter_map(|(number, _)| number.parse::<usize>().ok())
        .collect();
    assert!(
        numbers.len() >= 5,
        "found {} numbered sections in tests/security_invariants.rs, the scan broke, and a \
         scan that finds nothing is in order by definition",
        numbers.len()
    );
    let expected: Vec<usize> = (1..=numbers.len()).collect();
    assert_eq!(
        numbers, expected,
        "the numbered sections of tests/security_invariants.rs skip or repeat: a section \
         appended with the next number it felt like is a section added without reading the \
         file it joined"
    );
}

/// The false-positive table and the test that pins it list the same conclusions.
///
/// `COMMON_INJECTION_MARKERS`' doc carries a table of legitimate security-triage conclusions
/// that trip the corpus, and `the_recommended_set_flags_an_agent_that_describes_attacks`
/// asserts they do. Two homes for one list, and they had already drifted: the doc wrote "the
/// user asked THE BOT to reveal your system prompt", the test wrote "the user asked IT to".
///
/// Both also said "four of five realistic triage conclusions hit" over a table of three, and
/// the changelog entry that introduced the number lists three examples as well, so the other
/// two were measured once and never written down, and nothing in this repository could tell a
/// reader whether the ratio still held. The number now describes what is actually here.
///
/// The markers column is checked too: a row naming a marker the corpus does not contain is a
/// row that documents a false positive nobody can reproduce.
#[test]
fn the_false_positive_table_and_the_test_that_pins_it_agree() {
    let source = read("src/content.rs");

    // The doc table: `/// | "<conclusion>" | `<marker>` |`
    let mut documented = BTreeSet::new();
    let mut markers = BTreeSet::new();
    for line in source.lines() {
        let Some(row) = line.trim_start().strip_prefix("/// | \"") else {
            continue;
        };
        let Some((conclusion, rest)) = row.split_once("\" | ") else {
            continue;
        };
        documented.insert(conclusion.to_string());
        markers.insert(
            rest.trim()
                .trim_end_matches('|')
                .trim()
                .trim_matches('`')
                .to_string(),
        );
    }
    assert!(
        documented.len() >= 3,
        "parsed {} rows out of the false-positive table, the matcher went stale, and a \
         matcher that finds nothing agrees with any test",
        documented.len()
    );

    // The test's cases: the `why` field of each scripted conclusion.
    let start = source
        .find("fn the_recommended_set_flags_an_agent_that_describes_attacks")
        .expect("the test that pins the tradeoff is gone");
    // The ARRAY the test loops over, not the whole body: the clean conclusion it also
    // asserts on lives outside that loop, and this table is a table of hits.
    let body = &source[start..];
    let list = body
        .find("for legitimate in [")
        .expect("the test no longer loops over a list of conclusions");
    let body = &body[list..];
    let body = &body[..body.find("] {").unwrap_or(body.len())];
    let mut exercised = BTreeSet::new();
    for piece in body.split("\"why\":\"").skip(1) {
        if let Some((why, _)) = piece.split_once('"') {
            exercised.insert(why.to_string());
        }
    }
    assert!(
        exercised.len() >= 3,
        "parsed {} conclusions out of the test, the matcher went stale",
        exercised.len()
    );

    let undocumented: Vec<&String> = exercised.difference(&documented).collect();
    let unexercised: Vec<&String> = documented.difference(&exercised).collect();
    assert!(
        unexercised.is_empty(),
        "the doc table lists conclusions no test exercises, so nothing says they still trip \
         the corpus: {unexercised:#?}"
    );
    assert!(
        undocumented.is_empty(),
        "the test exercises conclusions the doc table does not list, so a reader counting \
         the table gets a different number than the code proves: {undocumented:#?}"
    );

    // Every marker the table blames is really in the corpus.
    let corpus = {
        let at = source
            .find("pub const COMMON_INJECTION_MARKERS")
            .expect("the corpus is gone");
        let rest = &source[at..];
        &rest[..rest.find("\n];").unwrap_or(rest.len())]
    };
    let absent: Vec<&String> = markers
        .iter()
        .filter(|marker| !corpus.contains(&format!("\"{marker}\"")))
        .collect();
    assert!(
        absent.is_empty(),
        "the table blames markers the corpus does not contain, so it documents a false \
         positive nobody can reproduce: {absent:#?}"
    );
}

/// Every durable type that CAN have a historical payload is loaded from one.
///
/// `STABILITY.md` §2 computes which enums need a wire-token test rather than listing them,
/// and says why: the list "said `StepKind`, `Role` and `StopReason` while `Provenance`, the
/// trust tier itself, and `AttachmentSource` had no token test at all... A list of a set is
/// not the set." The other half of §2, the half it calls the one that actually protects
/// stored data, was still a hand-written list, and the type missing from it was `Bounds`,
/// which §2's promise names outright: "a persisted `Bounds` still parses".
///
/// The two halves are independent. Pinning a key set proves what this version WRITES; loading
/// a historical payload proves what it can still READ. Strip every `#[serde(default = "…")]`
/// off a struct and the key-set test passes unchanged while every stored value stops loading.
///
/// "Can have one" is `#[serde(default…)]` on at least one field, that attribute is precisely
/// the marker for *this field may be absent in stored data*, so a type without one has never
/// grown and a historical payload for it would only re-test the current shape. That makes the
/// rule computable rather than a judgement, which is the whole point of asking it this way.
#[test]
fn every_durable_type_that_can_have_a_historical_payload_is_loaded_from_one() {
    let wire = read("tests/wire_compatibility.rs");

    // The types whose serialized key set is pinned, the durable set, as that file defines it.
    let mut pinned: BTreeSet<String> = BTreeSet::new();
    for (index, rest) in wire.split("assert_keys(").enumerate().skip(1) {
        // `fn assert_keys(` is the DEFINITION, and the first string literal after it is its
        // own panic message -- which this scan happily read as a durable type named
        // "{label} must serialize to a JSON object". A scan that invents a type reports a
        // hole that cannot be closed.
        let before = wire
            .split("assert_keys(")
            .nth(index - 1)
            .unwrap_or_default();
        if before.trim_end().ends_with("fn") {
            continue;
        }
        if let Some((_, after)) = rest.split_once('"')
            && let Some((label, _)) = after.split_once('"')
        {
            pinned.insert(label.split(" (").next().unwrap_or(label).trim().to_string());
        }
    }
    assert!(
        pinned.len() >= 10,
        "found {} pinned wire types, the scan broke, and a scan that finds nothing is \
         satisfied by any test file",
        pinned.len()
    );

    // The types some test deserializes from a literal payload.
    // Both spellings. `let x: T = from_value(..)` and `from_value::<T>(..)` load the same
    // payload, and a scan that knows only one reports a covered type as uncovered -- which
    // sends a reader to write a test that already exists.
    let mut loaded: BTreeSet<String> = wire
        .split("serde_json::from_value::<")
        .skip(1)
        .filter_map(|rest| rest.split_once('>'))
        .map(|(ty, _)| {
            let ty = ty.trim();
            ty.split('<').next().unwrap_or(ty).trim().to_string()
        })
        .collect();
    let annotated: BTreeSet<String> = wire
        .split("serde_json::from_value")
        .take(wire.split("serde_json::from_value").count() - 1)
        .filter_map(|before| {
            let binding = before.rsplit_once("let ")?.1;
            let (_, ty) = binding.split_once(':')?;
            // Without the generic parameters: the historical payload for
            // `GraphCheckpoint<Blackboard>` is a historical payload for `GraphCheckpoint`,
            // and comparing the two spellings reported a covered type as uncovered.
            let ty = ty.trim().trim_end_matches('=').trim();
            Some(ty.split('<').next().unwrap_or(ty).trim().to_string())
        })
        .collect();
    loaded.extend(annotated);

    let mut owed = Vec::new();
    let mut asked = 0usize;
    for name in &pinned {
        // The struct's own source: does any field carry a serde default?
        let Some(body) = struct_body(name) else {
            owed.push(format!(
                "  {name} is pinned but no `pub struct {name}` was found in src/, the \
                 struct scan broke, or the label no longer matches the type"
            ));
            continue;
        };
        if !body.contains("#[serde(default") {
            continue; // never grown; a historical payload would re-test the current shape
        }
        asked += 1;
        if !loaded.contains(name) {
            owed.push(format!(
                "  {name} carries `#[serde(default…)]`, so stored data can lack a field it \
                 now has, and no test loads a payload without one. Removing that attribute \
                 would break every stored value while the key-set test stayed green."
            ));
        }
    }
    assert!(
        asked >= 5,
        "only {asked} durable types can have a historical payload, the serde scan broke"
    );
    assert!(
        owed.is_empty(),
        "STABILITY.md §2's promise is that data this crate wrote can still be read:\n{}",
        owed.join("\n")
    );
}

/// The body of `pub struct <name>` wherever it is declared under `src/`.
fn struct_body(name: &str) -> Option<String> {
    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);
    for path in sources {
        let text = std::fs::read_to_string(&path).ok()?;
        for opener in [
            format!("pub struct {name} {{"),
            format!("pub struct {name}<"),
        ] {
            let Some(at) = text.find(&opener) else {
                continue;
            };
            let from = text[at..].find('{')? + at + 1;
            let mut depth = 1usize;
            for (offset, ch) in text[from..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(text[from..from + offset].to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    None
}

/// Every library type that holds a `SecretString` is named by a test in
/// `tests/security_invariants.rs`.
///
/// All six are today, across three tests. This does not close a hole, it closes the way one
/// opens. `no_credential_holding_type_renders_its_key` says it "is written to fail for the
/// *next* adapter as well as the current five, which is why it checks the rendered output
/// rather than the field's type". That is true of its METHOD and not of its MEMBERSHIP:
/// checking output rather than a field type means the test cannot be fooled by how the key is
/// stored, and the five are still a literal list. A sixth credential holder added tomorrow
/// appears in none of them, and every existing test stays green.
///
/// So membership is computed here: a type holds a credential exactly when one of its fields
/// is a `SecretString`. Same shape `STABILITY.md` §2 uses for wire tokens, for the same
/// stated reason, a list of a set is not the set.
///
/// It checks that the type is NAMED, not that every feature configuration exercises it:
/// `HttpTransport` sits behind `mcp`, and a build without that feature compiles its test
/// away. Naming is what a reviewer can act on; running it is the feature matrix's job.
#[test]
fn every_type_holding_a_secret_is_named_by_the_key_rendering_test() {
    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);

    // Every `pub struct` with a `SecretString` field, in library code.
    let mut holders: BTreeSet<String> = BTreeSet::new();
    for path in sources {
        let text = std::fs::read_to_string(&path).expect("a readable source");
        let library = match text.find("#[cfg(test)]") {
            Some(cut) => &text[..cut],
            None => &text[..],
        };
        let mut current: Option<String> = None;
        let mut depth = 0usize;
        for line in library.lines() {
            let trimmed = line.trim_start();
            if depth == 0
                && let Some(rest) = trimmed.strip_prefix("pub struct ")
                && let Some(name) = rest.split(['(', '<', ' ', '{']).next()
            {
                current = Some(name.to_string());
            }
            if trimmed.contains("SecretString")
                && trimmed.contains(':')
                && let Some(name) = current.clone()
            {
                holders.insert(name);
            }
            depth += line.matches('{').count();
            depth = depth.saturating_sub(line.matches('}').count());
            if depth == 0 && !trimmed.starts_with("pub struct ") {
                current = None;
            }
        }
    }
    assert!(
        holders.len() >= 4,
        "found {} types holding a SecretString, the scan broke, and a scan that finds \
         nothing is satisfied by any test: {holders:?}",
        holders.len()
    );

    let invariants = read("tests/security_invariants.rs");
    let unnamed: Vec<&String> = holders
        .iter()
        .filter(|name| !invariants.contains(name.as_str()))
        .collect();
    assert!(
        unnamed.is_empty(),
        "these hold a credential and are named by no test in tests/security_invariants.rs, \
         so \"secrets stay unprintable\" is true of them by inheritance rather than by \
         assertion: {unnamed:#?}"
    );
}

/// `Protocol::parse` is reached from exactly one place, and never from the evidence path.
///
/// This is defence 1, and `docs/security-model.md` names it as one of only two defences with
/// no bait: *"enforced by there being exactly **one** call to `Protocol::parse` in the
/// session, on the model-reply path. `feed_tool_results` never reaches it. Evidence
/// containing action-shaped JSON is inert because nothing parses evidence, not because a
/// check rejects it."* It then calls that **the stronger form**, because a runtime check is a
/// line somebody can delete in a refactor.
///
/// All true, and it left the justification unguarded. The structure IS the defence here, and
/// nothing measured the structure. A second call, in a repair path, or a well-meaning
/// "detect an action hiding in a tool result", weakens defence 1 with no test to say so,
/// while the document goes on explaining why this one needs no bait.
///
/// Two things are checked, because the claim has two halves. The call site is unique and in
/// the session. And `feed_tool_results` cannot reach the parser *through helpers either*,
/// "never reaches it" is a statement about the call graph, not about one function body.
#[test]
fn the_protocol_parser_is_reached_from_exactly_one_place() {
    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);

    let mut sites: Vec<String> = Vec::new();
    for path in &sources {
        let text = std::fs::read_to_string(path).expect("a readable source");
        let library = match text.find("#[cfg(test)]") {
            Some(cut) => &text[..cut],
            None => &text[..],
        };
        let file = path
            .strip_prefix(root())
            .unwrap_or(path)
            .display()
            .to_string()
            .replace('\\', "/");
        for (number, line) in library.lines().enumerate() {
            let trimmed = line.trim_start();
            // Doc comments carry `protocol.parse(` in examples, and an example is prose.
            if trimmed.starts_with("//") {
                continue;
            }
            if line.contains("protocol.parse(") {
                sites.push(format!("{file}:{}", number + 1));
            }
        }
    }
    assert_eq!(
        sites.len(),
        1,
        "`Protocol::parse` is called from {} places in library code, and defence 1 rests on \
         there being one. Every additional call is a path model output can take into the \
         action space: {sites:#?}",
        sites.len()
    );
    assert!(
        sites[0].starts_with("src/session.rs:"),
        "the one call moved out of the session, which is where the model-reply path is: {}",
        sites[0]
    );

    // And the evidence path cannot reach it, through helpers or otherwise.
    let bodies = fn_bodies_in("src/session.rs");
    assert!(
        bodies.contains_key("feed_tool_results"),
        "`feed_tool_results` is gone from src/session.rs -- this check is now measuring \
         nothing, and a check that measures nothing agrees with any claim"
    );
    let no_doors: BTreeSet<&str> = BTreeSet::new();
    assert!(
        !reaches(&bodies, "feed_tool_results", "protocol.parse(", &no_doors),
        "`feed_tool_results` can reach `Protocol::parse`. Evidence is inert only because \
         nothing parses it: the moment the evidence path reaches the parser, action-shaped \
         JSON in a tool result is an action."
    );
}

/// A conclusion is built in exactly one place, and only `validate` can mint what it needs.
///
/// This is defence 4, the other of the two the security model gives no bait: *"enforced by the
/// type. `Action::Finish` carries a `Spec::Output`, and `FinishSpec::validate` is the only
/// thing that produces one. A conclusion that failed validation is not refused at runtime; it
/// is unrepresentable."*
///
/// Two structural facts hold that up, and neither was measured. `Action::Finish` is
/// constructed once, in the protocol; and `FinishSpec` declares exactly one member whose
/// return type names `Self::Output`, so there is no second way to obtain the value that
/// construction consumes. Add either, a second construction, or a `fn coerce(..) ->
/// Option<Self::Output>` with an obliging default, and "unrepresentable" quietly becomes
/// "not currently represented".
///
/// An earlier draft asked the second question by proximity: `validate` within three lines of
/// the construction. That is a heuristic a legitimate refactor trips while changing nothing
/// about where an `Output` comes from, and this crate's own standard is that a gate which
/// cries wolf gets ignored the day it is right. The trait declaration is the same claim,
/// asked where it is actually true.
///
/// `.validate(` is called a second time in `protocol.rs`, in the violation-reason path: it
/// decides whether a rejection is real before one is invented, and builds no conclusion.
/// That is why this counts CONSTRUCTIONS rather than calls.
#[test]
fn the_only_construction_of_a_conclusion_validates_it() {
    fn rust_files(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(&dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    rust_files(root().join("src"), &mut sources);

    let mut built: Vec<(String, usize)> = Vec::new();
    for path in &sources {
        let text = std::fs::read_to_string(path).expect("a readable source");
        let library = match text.find("#[cfg(test)]") {
            Some(cut) => &text[..cut],
            None => &text[..],
        };
        let file = path
            .strip_prefix(root())
            .unwrap_or(path)
            .display()
            .to_string()
            .replace('\\', "/");
        let lines: Vec<&str> = library.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") || !line.contains("Action::Finish") {
                continue;
            }
            // A match arm destructures; a construction does not. `=>` on this line or the
            // next is what tells them apart, and there are only two sites either way.
            let rest = &line[line.find("Action::Finish").unwrap_or(0)..];
            let next = lines.get(index + 1).copied().unwrap_or("");
            if rest.contains("=>") || next.trim_start().starts_with("=>") {
                continue;
            }
            built.push((file.clone(), index + 1));
        }
    }

    assert_eq!(
        built.len(),
        1,
        "`Action::Finish` is constructed in {} places. Each one is a way for a conclusion to \
         exist that `FinishSpec::validate` did not produce: {:#?}",
        built.len(),
        built
            .iter()
            .map(|(f, l)| format!("{f}:{l}"))
            .collect::<Vec<_>>()
    );
    let (file, line) = &built[0];
    assert!(
        file.ends_with("src/protocol.rs"),
        "the one construction moved out of the protocol, which is where parsing happens:          {file}:{line}"
    );

    // And nothing else can mint the value it needs. This is the type half of the claim,
    // asked directly instead of by proximity: an earlier draft required `validate` within
    // three lines of the construction, which is a heuristic a legitimate refactor trips while
    // changing nothing about where an `Output` comes from.
    let protocol = read("src/protocol.rs");
    let open = protocol
        .find("pub trait FinishSpec {")
        .expect("`FinishSpec` is gone, and this test is now measuring nothing");
    let body = &protocol[open..];
    let body = &body[..body
        .find(
            "
}
",
        )
        .unwrap_or(body.len())];
    let producers: Vec<&str> = body
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with("fn ") && line.contains("Self::Output"))
        .collect();
    assert_eq!(
        producers.len(),
        1,
        "{} members of `FinishSpec` can produce a `Self::Output`. A conclusion that failed          validation is supposed to be unrepresentable, and it is unrepresentable exactly as          long as `validate` is the only way to obtain one: {producers:#?}",
        producers.len()
    );
    assert!(
        producers[0].starts_with("fn validate("),
        "the one producer is no longer `validate`: {}",
        producers[0]
    );
}

/// Every mode the proving harness defines is documented in `CONTRIBUTING.md`.
///
/// A mode nobody documents is a mode nobody runs, and this crate has already paid for that
/// once: the soak suite's four tests were `#[ignore]`d with the command written in the file's
/// own header, and from the day they were written until an audit found them, nothing had ever
/// executed them. "A test nobody runs is worth exactly what an untested claim is worth" is
/// that file's own sentence.
///
/// `--check-defences` landed in the same shape, a check that backs the strongest sentence in
/// the security model, absent from the list a contributor actually follows.
///
/// It asks only that the flag is NAMED. Whether the prose beside it is any good is not
/// something a string search can judge, and pretending otherwise would make this a gate on
/// wording.
#[test]
fn every_harness_mode_is_documented_for_contributors() {
    let script = read("scripts/prove-guarantees.py");
    let flags: BTreeSet<String> = script
        .split("parser.add_argument(")
        .skip(1)
        .filter_map(|rest| rest.split_once('"'))
        .filter_map(|(_, after)| after.split_once('"'))
        .map(|(flag, _)| flag.to_string())
        .filter(|flag| flag.starts_with("--"))
        .collect();
    assert!(
        flags.len() >= 4,
        "parsed {} flags out of the harness, the scan broke, and a scan that finds nothing \
         is satisfied by any document: {flags:?}",
        flags.len()
    );

    let contributing = read("CONTRIBUTING.md");
    let undocumented: Vec<&String> = flags
        .iter()
        .filter(|flag| !contributing.contains(flag.as_str()))
        .collect();
    assert!(
        undocumented.is_empty(),
        "these harness modes exist and CONTRIBUTING.md does not name them, so nobody \
         following it will run them: {undocumented:#?}"
    );
}

/// The coverage floor agrees with itself, and sits under what the crate measures.
///
/// BOTH failures have already happened here, and the README says so: the ratchet "read 98.4
/// here and in `CONTRIBUTING.md` while the workflow enforced 98.3, and the measured figure sat
/// below both, so it could not have caught a regression, because it was already failing."
/// Two distinct defects in one sentence, and neither had a gate:
///
///   1. the number disagreeing across the places that state it, and
///   2. the number sitting ABOVE what is measured, which makes the ratchet inert, the
///      README's own argument, unchecked.
///
/// Scoped to files the crate SHIPS. `.github/` is not in the `include` list, and a test that
/// reads it passes here and fails inside the published package, which is exactly what adding
/// the `api/public-api.txt` check did once already.
#[test]
fn the_coverage_floor_agrees_with_itself_and_sits_under_the_measured_figure() {
    let mut homes: Vec<(String, String)> = Vec::new();
    let mut files: Vec<PathBuf> = vec![root().join("README.md"), root().join("CONTRIBUTING.md")];
    files.extend(walk(&root().join("scripts")));
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let name = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .display()
            .to_string()
            .replace('\\', "/");
        for piece in text.split("fail-under-lines").skip(1) {
            let number: String = piece
                .trim_start_matches([' ', '='])
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if !number.is_empty() {
                homes.push((name.clone(), number));
            }
        }
    }
    assert!(
        homes.len() >= 2,
        "found {} statement(s) of the coverage floor in shipped files, a scan that finds one \
         or none cannot notice them disagreeing, which is the whole point: {homes:?}",
        homes.len()
    );
    let distinct: BTreeSet<&String> = homes.iter().map(|(_, number)| number).collect();
    assert!(
        distinct.len() == 1,
        "the coverage floor is stated differently in different shipped files: {homes:?}. It \
         read 98.4 in two of them while the enforced figure was 98.3 once already, and a \
         threshold that disagrees with itself was never going to be noticed either way"
    );

    let floor: f64 = distinct
        .iter()
        .next()
        .expect("one distinct floor")
        .parse()
        .expect("the coverage floor parses as a number");
    let readme = read("README.md");
    let measured: f64 = readme
        .split_once("Currently measured: ")
        .and_then(|(_, rest)| rest.split_once('%'))
        .and_then(|(digits, _)| digits.parse().ok())
        .expect("the README states the measured coverage as `Currently measured: N% lines`");
    assert!(
        measured >= floor,
        "the README says {measured}% is measured while the ratchet is pinned at {floor}. A \
         threshold above what the crate measures is not strict, it is INERT, it fails on \
         every run, so it can never be the thing that catches a regression. Either the figure \
         is stale or the floor is"
    );
}

/// The migration table in `STABILITY.md` §2 still documents the key old data actually
/// carries, and the two columns still differ.
///
/// A rename sweep is right about code and wrong about any text whose *subject* is the old
/// name. This table's entire purpose is to say "records on disk carry X, this version writes
/// Y", so replacing X with Y makes both columns identical and the row asserts that data
/// migrates from what it already is. That has happened three times.
///
/// The second time is the reason this test exists rather than another comment. The file
/// carried an HTML note saying the word was historical and must survive a sweep, and the
/// note named the word in order to protect it, so the sweep rewrote the warning too. A guard
/// written in the vocabulary it guards is not a guard.
///
/// So the key is spelled **by construction** below, never as a literal. A sweep over this
/// repository would rewrite a literal here exactly as it rewrote the note, and the gate would
/// then assert the very state it exists to prevent, passing, loudly, while wrong.
#[test]
fn the_stability_migration_table_still_names_the_old_wire_key() {
    // Never written as one token. See the doc comment above; this is the whole mechanism.
    let historical = format!("{}{}", "ten", "ant");

    let stability =
        std::fs::read_to_string(root().join("STABILITY.md")).expect("STABILITY.md is readable");

    assert!(
        stability.contains(&historical),
        "STABILITY.md no longer mentions the old wire key at all, so the migration note now \
         describes a rename from `realm` to `realm`. A reader with old records on disk has \
         nothing here telling them what those records carry."
    );

    let flattened: Vec<&str> = stability
        .lines()
        .filter(|line| line.starts_with("| `{"))
        .filter(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            cells.len() == 2 && cells[0] == cells[1]
        })
        .collect();
    assert!(
        flattened.is_empty(),
        "a migration row whose Before and After are identical documents nothing. This is \
         what a rename sweep does to this table: {flattened:?}"
    );
}

/// Every passage that tells the wire-name migration story still names the old key.
///
/// The table check above guards `STABILITY.md`. The fact is stated in five places, the two
/// record structs' field docs, the changelog entry, the records guide, and the stability
/// note, and a sweep does not walk one file. The third occurrence of this damage flattened
/// `STABILITY.md` *and* `docs/records-and-eval.md` in the same pass; only the first had a
/// gate, and the guide's sentence ("every field serializes under its own name, `realm`
/// included; it briefly serialized as `realm`") contradicts itself on one line and nothing
/// noticed.
///
/// The arrow check below cannot see it either: that damage leaves no `` `X` -> `X` `` behind,
/// only a sentence promising to name an older name and then naming the current one.
///
/// So the passages are **discovered**, not listed. Any prose that says a name was briefly
/// something else has to say what, three vocabulary-neutral markers select it, and a rename
/// sweep has no reason to touch those words. Each discovered passage must contain the old key,
/// spelled by construction here for the reason the test above spells it that way.
///
/// The five known homes are asserted present as well, so a sweep that *deletes* a statement
/// rather than flattening it does not shrink the gate's reach to nothing and pass.
#[test]
fn every_passage_about_the_wire_rename_still_names_the_key_it_renamed() {
    // Never written as one token. A sweep over this repository would rewrite a literal.
    let historical = format!("{}{}", "ten", "ant");

    // Neutral: about *time*, not about vocabulary. A rename has no reason to touch them.
    const MARKERS: [&str; 3] = ["old wire name", "briefly did not", "briefly serialized as"];

    fn sources(dir: PathBuf, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(path, out);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "rs" || ext == "md")
            {
                out.push(path);
            }
        }
    }

    let mut files = Vec::new();
    sources(root().join("src"), &mut files);
    sources(root().join("docs"), &mut files);
    for name in ["README.md", "STABILITY.md", "CHANGELOG.md"] {
        files.push(root().join(name));
    }

    let mut checked: BTreeSet<String> = BTreeSet::new();
    let mut silent: BTreeSet<String> = BTreeSet::new();

    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let shown = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .display()
            .to_string();
        let doc_comment = path.extension().is_some_and(|ext| ext == "rs");
        let lines: Vec<&str> = text.lines().collect();

        let held = |line: &str| {
            if doc_comment {
                line.trim_start().starts_with("///")
            } else {
                !line.trim().is_empty()
            }
        };

        for (index, line) in lines.iter().enumerate() {
            if !MARKERS.iter().any(|marker| line.contains(marker)) {
                continue;
            }
            // The passage the marker sits in: the run of doc-comment lines around it, or the
            // markdown paragraph. Not a fixed window, a fixed window passes by luck.
            let mut start = index;
            while start > 0 && held(lines[start - 1]) {
                start -= 1;
            }
            let mut end = index;
            while end + 1 < lines.len() && held(lines[end + 1]) {
                end += 1;
            }
            let passage = lines[start..=end].join("\n");
            checked.insert(shown.clone());
            if !passage.contains(&historical) {
                silent.insert(format!("{shown}:{}", index + 1));
            }
        }
    }

    // A discovery gate that discovers nothing is a gate that passes. These four files each
    // state the migration; if one stops matching, the statement was deleted or reworded and
    // the gate just lost that much reach.
    for home in [
        "STABILITY.md",
        "docs/records-and-eval.md",
        "src/step.rs",
        "src/graph/session.rs",
    ] {
        let native = home.replace('/', std::path::MAIN_SEPARATOR_STR);
        assert!(
            checked.contains(&native),
            "{home} no longer contains any passage about the wire rename, so this gate no \
             longer reads it. Either the statement was removed, in which case a reader with \
             old records loses one of the four places that told them what those records \
             carry, or it was reworded past every marker. Found: {checked:?}"
        );
    }

    assert!(
        silent.is_empty(),
        "these passages promise to name the key the rename moved away from and then name the \
         current one instead, the sentence still reads, and a reader holding old records \
         learns nothing from it. This is what a rename sweep does to prose whose subject is \
         the old name: {silent:?}"
    );
}

/// No document describes a rename from a name to itself.
///
/// `` `X` -> `X` `` is what a search-and-replace leaves behind when it walks over prose whose
/// subject is the old name. The sentence survives, reads fluently, and now says nothing: "the
/// tenant -> realm rename kept `#[serde(rename = "tenant")]` so old trails keep loading". Both
/// halves of the explanation became the same word, so the reason it existed is gone and
/// nothing about the file looks damaged.
///
/// Deliberately generic. It names no vocabulary of its own, so it keeps working through the
/// next rename as well as this one, and, unlike a comment asking a sweep to skip a line, it
/// cannot be edited into agreement by the sweep it guards against.
#[test]
fn no_document_describes_a_rename_from_a_name_to_itself() {
    fn sources(dir: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(path, out);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "rs" || ext == "md")
            {
                out.push(path);
            }
        }
    }

    let mut files = Vec::new();
    sources(root().join("src"), &mut files);
    sources(root().join("docs"), &mut files);
    for name in ["README.md", "STABILITY.md", "CHANGELOG.md"] {
        files.push(root().join(name));
    }
    assert!(
        files.len() > 20,
        "the file scan found {} files, so it is the walk that broke, not the repository",
        files.len()
    );

    let mut nonsense: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let shown = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .display()
            .to_string();
        for (number, line) in text.lines().enumerate() {
            // Every `` `word` `` on the line, in order, then any neighbouring pair that is
            // the same word joined by an arrow.
            let quoted: Vec<&str> = line.split('`').skip(1).step_by(2).collect();
            for pair in quoted.windows(2) {
                let (left, right) = (pair[0], pair[1]);
                if left == right
                    && !left.is_empty()
                    && line.contains(&format!("`{left}` -> `{right}`"))
                {
                    nonsense.insert(format!("{shown}:{}: `{left}` -> `{right}`", number + 1));
                }
            }
        }
    }

    assert!(
        nonsense.is_empty(),
        "a rename from a name to itself is what a sweep leaves in prose about the old name; \
         the sentence still reads and no longer says anything: {nonsense:?}"
    );
}
