#!/usr/bin/env python3
"""Run every offline example and hold its output to a recorded expectation.

Why this exists
---------------
Eleven of the twenty-six examples assert their own claims. Fifteen only print. Running
those thirteen proves they do not *crash*; it proves nothing about whether they still do what
they say. A silent behavioural change, a budget that stops accruing, a fence that stops
wrapping, a refusal that turns into an answer, passes a run-it-and-check-the-exit-code gate
without a murmur.

So each example folder carries an `expected-output.txt`, and this script diffs against it.
That gives the print-only examples the property the asserting ones already have: they fail
when the thing they demonstrate stops being true. It is also strictly more sensitive than
hand-written assertions, because it covers every line rather than the few someone thought to
assert, including the ones nobody would have thought to assert.

Nondeterminism
--------------
Some output genuinely varies between runs: elapsed milliseconds, byte counts of a JSON
checkpoint, a token figure that moves when a message is reworded. Those are normalised below
rather than removed, so the *shape* of the line is still checked, `took 14 ms` and
`took 9 ms` both become `took <N> ms`, and a line that stops printing a duration at all still
fails. Normalising is a deliberate loss of precision; each rule is here because a real run
varied, not pre-emptively.

Usage
-----
    python scripts/check-examples.py            # verify; non-zero exit on any drift
    python scripts/check-examples.py --update   # re-record, after an INTENDED change
    python scripts/check-examples.py --only mcp # just the ones whose name contains "mcp"

`--update` is the dangerous one: it makes any drift the new truth. Read the diff it prints
before committing what it wrote, that diff is the review, and it is the only review.
"""

from __future__ import annotations

import argparse
import difflib
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
EXAMPLES = ROOT / "examples"
GOLDEN = "expected-output.txt"

# Examples that need a live model endpoint. They say so in their own headers, and this
# script has no model server to give them, so they are never run here.
LIVE_ONLY = {"live_validation", "live_advanced"}

# Feature sets, read from Cargo.toml so this file cannot disagree with the manifest.
def required_features(name: str) -> list[str]:
    manifest = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    block = re.search(
        r'\[\[example\]\]\s*\nname = "' + re.escape(name) + r'"\s*\nrequired-features = \[([^\]]*)\]',
        manifest,
    )
    if not block:
        return []
    return re.findall(r'"([^"]+)"', block.group(1))


# Each rule replaces a value that genuinely moves between runs. Ordered most specific first.
NORMALISERS: list[tuple[re.Pattern[str], str]] = [
    (re.compile(r"\b\d+(\.\d+)? ?ms\b"), "<N>ms"),
    (re.compile(r"\b\d+(\.\d+)? ?(µs|us)\b"), "<N>us"),
    (re.compile(r"\b\d+ bytes\b"), "<N> bytes"),
    (re.compile(r"\b\d+ chars\b"), "<N> chars"),
    # Durations rendered by Debug, e.g. `3600s`, `1.5s`, `250ns`.
    (re.compile(r"\b\d+(\.\d+)?(ns|s)\b"), "<N>"),
    # Windows and POSIX path separators in any absolute path this repo prints.
    (re.compile(re.escape(str(ROOT)).replace("\\\\", "[\\\\/]")), "<REPO>"),
]


# Collapse the whitespace a normalised value displaced.
#
# Found the hard way. `production_pipeline` right-aligns its durations with `{took:>7}`, so a
# node that took 15ms prints two leading spaces and one that took 9ms prints three. The
# substitutions above turn both numbers into `<N>`, and leave the padding exactly as it was,
# so a recording made on one machine failed against a run on a faster one. It surfaced as a
# Linux-vs-Windows difference, but nothing about it is platform-specific: it is a false
# positive that fires whenever a timing-dependent value changes digit count, on any
# right-aligned numeric column, forever.
#
# A gate that cries wolf on machine speed gets muted, and then it is not a gate.
PADDING_BEFORE_TOKEN = re.compile(r"[ \t]{2,}(?=<N>)")


def normalise(text: str) -> str:
    text = text.replace("\r\n", "\n")
    for pattern, replacement in NORMALISERS:
        text = pattern.sub(replacement, text)
    text = PADDING_BEFORE_TOKEN.sub(" ", text)
    return text.strip() + "\n"


def run_example(name: str) -> tuple[int, str]:
    features = required_features(name)
    command = ["cargo", "run", "--quiet", "--example", name]
    if features:
        command += ["--features", ",".join(features)]
    # UTF-8 explicitly, NOT `text=True`.
    #
    # `text=True` decodes with the platform's locale codec. On Windows that is cp1252, so an
    # em dash the example correctly emitted as UTF-8 `e2 80 94` came back as three mojibake
    # characters and was then written into the recording as UTF-8, a golden file that is
    # corrupt but self-consistent, matching on every re-run because the same wrong decode
    # happens each time.
    #
    # It would have failed on the first Linux run regardless: there the locale
    # is UTF-8, so the correct bytes would not have matched the recorded mojibake. Rust
    # writes UTF-8 to stdout on every platform, so decoding as UTF-8 is simply right.
    finished = subprocess.run(
        command, cwd=ROOT, capture_output=True, encoding="utf-8", errors="replace"
    )
    # stdout only: stderr carries cargo's own progress, which is not the example's output.
    return finished.returncode, finished.stdout


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--update", action="store_true", help="re-record every expectation")
    parser.add_argument("--only", default="", help="only examples whose name contains this")
    options = parser.parse_args()

    names = sorted(
        directory.name
        for directory in EXAMPLES.iterdir()
        if directory.is_dir() and (directory / "main.rs").is_file()
    )
    names = [n for n in names if n not in LIVE_ONLY and options.only in n]
    if not names:
        print(f"no example matches --only {options.only!r}", file=sys.stderr)
        return 2

    failures: list[str] = []
    for name in names:
        code, stdout = run_example(name)
        if code != 0:
            failures.append(f"{name}: exited {code}")
            print(f"  FAIL    {name} (exit {code})")
            continue

        actual = normalise(stdout)
        golden = EXAMPLES / name / GOLDEN

        if options.update:
            previous = golden.read_text(encoding="utf-8") if golden.exists() else ""
            golden.write_text(actual, encoding="utf-8", newline="\n")
            verb = "unchanged" if previous == actual else ("recorded" if not previous else "UPDATED")
            print(f"  {verb:9s} {name}")
            if previous and previous != actual:
                # Print what changed: an update nobody reads is a rubber stamp.
                for line in difflib.unified_diff(
                    previous.splitlines(), actual.splitlines(), "before", "after", lineterm=""
                ):
                    print(f"      {line}")
            continue

        if not golden.exists():
            failures.append(f"{name}: no {GOLDEN} (run with --update)")
            print(f"  MISSING {name}, no recorded output")
            continue

        expected = golden.read_text(encoding="utf-8").replace("\r\n", "\n")
        if expected == actual:
            print(f"  ok      {name}")
        else:
            failures.append(f"{name}: output drifted")
            print(f"  DRIFT   {name}")
            for line in difflib.unified_diff(
                expected.splitlines(), actual.splitlines(), "expected", "actual", lineterm=""
            ):
                print(f"      {line}")

    print()
    if failures:
        print(f"{len(failures)} example(s) failed:", file=sys.stderr)
        for failure in failures:
            print(f"  - {failure}", file=sys.stderr)
        print(
            "\nIf a change was intended, re-record with:\n"
            "    python scripts/check-examples.py --update\n"
            "and read the diff it prints before committing.",
            file=sys.stderr,
        )
        return 1

    print(f"{len(names)} example(s) match their recorded output.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
