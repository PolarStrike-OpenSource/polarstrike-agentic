#!/usr/bin/env python3
"""Split the uncovered lines into the ones that matter and the ones that cannot.

Why this exists
---------------
`cargo llvm-cov` instruments this crate's own `#[cfg(test)]` modules. A `panic!()` arm inside
a test's `match`, code unreachable *precisely because the test passes*, is counted exactly
like an unexercised library branch. So the headline percentage moves DOWN when defensive tests
are added, and the honest response to a falling number is sometimes "good".

That makes the percentage a poor gate and the *library* share of the misses a good one. This
script separates them and prints every library miss with its source line, because that list is
the actionable signal: it is how three untested public methods were found in this release.

The README quotes both figures. Before this script they were counted by hand, which meant they
were right on the day they were written and drifting silently every day after.

Which measurement
-----------------
Deliberately the LCOV export, not the summary table, and they do NOT agree: the summary counts
21,579 lines where the per-line export counts 20,213, because the summary counts a generic
function once per instantiation. The percentage the floor gates on (`--fail-under-lines`) comes from
the summary; the split below comes from the export, which is the only output that says which
line. Two numbers from two denominators, said out loud rather than averaged into one that is
true of neither.

Usage
-----
    python scripts/coverage-split.py            # collect, then split (slow, correct)
    python scripts/coverage-split.py --reuse    # re-render the last collection (fast)
    python scripts/coverage-split.py --fail-over 140   # non-zero exit if library misses exceed

Exit codes: 0 fine, 1 over the `--fail-over` bound, 2 the measurement itself failed.
"""

from __future__ import annotations

import argparse
import collections
import pathlib
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent


def blank_noncode(source: str) -> str:
    """Return `source` with every comment and string literal replaced by spaces.

    Newlines are preserved, so line numbers and offsets are unchanged. Brace matching is only
    safe on the result: this crate has `{` inside doc comments, inside JSON string literals,
    and inside `format!` templates, and a naive scan counts all three.
    """
    out: list[str] = []
    i, n = 0, len(source)
    while i < n:
        c = source[i]
        two = source[i : i + 2]
        if two == "//":
            while i < n and source[i] != "\n":
                out.append(" ")
                i += 1
            continue
        if two == "/*":
            depth = 0  # Rust block comments nest.
            while i < n:
                if source[i : i + 2] == "/*":
                    depth += 1
                    out.append("  ")
                    i += 2
                    continue
                if source[i : i + 2] == "*/":
                    depth -= 1
                    out.append("  ")
                    i += 2
                    if depth == 0:
                        break
                    continue
                out.append("\n" if source[i] == "\n" else " ")
                i += 1
            continue
        if c == "r" and i + 1 < n and source[i + 1] in '#"':
            j = i + 1
            hashes = 0
            while j < n and source[j] == "#":
                hashes += 1
                j += 1
            if j < n and source[j] == '"':
                terminator = '"' + "#" * hashes
                end = source.find(terminator, j + 1)
                end = n if end == -1 else end + len(terminator)
                out.append("".join("\n" if ch == "\n" else " " for ch in source[i:end]))
                i = end
                continue
        if c == '"':
            j = i + 1
            while j < n:
                if source[j] == "\\":
                    j += 2
                    continue
                if source[j] == '"':
                    j += 1
                    break
                j += 1
            out.append("".join("\n" if ch == "\n" else " " for ch in source[i:j]))
            i = j
            continue
        if c == "'":
            # A lifetime (`'a`) is not a literal, and this crate has far more lifetimes than
            # char literals. Only treat it as a literal when it closes within four characters,
            # which covers `'x'` and `'\n'`.
            for width in (3, 4):
                if source[i + width - 1 : i + width] == "'":
                    out.append(" " * width)
                    i += width
                    break
            else:
                out.append(c)
                i += 1
            continue
        out.append(c)
        i += 1
    return "".join(out)


def cfg_test_spans(path: pathlib.Path) -> list[tuple[int, int]]:
    """Inclusive, 1-indexed line spans of every `#[cfg(test)]` item in `path`."""
    code = blank_noncode(path.read_text(encoding="utf-8"))
    spans: list[tuple[int, int]] = []
    needle = "#[cfg(test)]"
    start = code.find(needle)
    while start != -1:
        brace = code.find("{", start)
        if brace == -1:
            break
        depth, i, n = 0, brace, len(code)
        while i < n:
            if code[i] == "{":
                depth += 1
            elif code[i] == "}":
                depth -= 1
                if depth == 0:
                    break
            i += 1
        spans.append((code.count("\n", 0, start) + 1, code.count("\n", 0, i) + 1))
        start = code.find(needle, i)
    return spans


def uncovered(reuse: bool) -> dict[pathlib.Path, list[int]]:
    """Every line llvm-cov recorded with an execution count of zero, by file."""
    with tempfile.TemporaryDirectory() as scratch:
        report = pathlib.Path(scratch) / "coverage.lcov"
        command = ["cargo", "llvm-cov"]
        command += ["report"] if reuse else ["--all-features"]
        command += ["--lcov", "--output-path", str(report)]
        finished = subprocess.run(
            command, cwd=ROOT, capture_output=True, encoding="utf-8", errors="replace"
        )
        if finished.returncode != 0:
            print(finished.stdout[-4000:], file=sys.stderr)
            print(finished.stderr[-4000:], file=sys.stderr)
            raise SystemExit(2)
        text = report.read_text(encoding="utf-8")

    found: dict[pathlib.Path, list[int]] = {}
    current: pathlib.Path | None = None
    for line in text.splitlines():
        if line.startswith("SF:"):
            current = pathlib.Path(line[3:].strip())
            # Macros expanded into this crate (tokio::select!, for one) are reported against the
            # dependency's own source in the Cargo registry. Those lines are not this crate's.
            if not current.resolve().is_relative_to(ROOT):
                current = None
        elif line.startswith("DA:") and current is not None:
            number, count = line[3:].split(",")[:2]
            if int(count) == 0:
                found.setdefault(current, []).append(int(number))
    return found


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reuse", action="store_true", help="re-render the last collection")
    parser.add_argument(
        "--fail-over",
        type=int,
        default=None,
        help="exit non-zero if the LIBRARY misses exceed this",
    )
    options = parser.parse_args()

    found = uncovered(options.reuse)
    if not found:
        print("no uncovered lines reported - is the measurement wired up?", file=sys.stderr)
        return 2

    in_tests = 0
    library: dict[pathlib.Path, list[int]] = collections.OrderedDict()
    for path in sorted(found):
        if not path.exists():
            print(f"  ?  {path} was reported but does not exist", file=sys.stderr)
            continue
        spans = cfg_test_spans(path)
        for number in sorted(found[path]):
            if any(start <= number <= end for start, end in spans):
                in_tests += 1
            else:
                library.setdefault(path, []).append(number)

    library_count = sum(len(numbers) for numbers in library.values())
    total = in_tests + library_count

    print("Uncovered lines, by what they are\n")
    for path, numbers in library.items():
        source = path.read_text(encoding="utf-8").splitlines()
        print(f"  {path.relative_to(ROOT).as_posix()}")
        for number in numbers:
            text = source[number - 1].strip() if number <= len(source) else "<past EOF>"
            print(f"      {number:>5}  {text[:96]}")
    print()
    print(f"  {total:>4} uncovered lines (per-line export; the summary table counts more,")
    print("       because it counts a generic function once per instantiation)")
    print(f"  {in_tests:>4} inside `#[cfg(test)]` - unreachable BECAUSE the test passes")
    print(f"  {library_count:>4} in the library - the list above, and the only actionable half")

    if options.fail_over is not None and library_count > options.fail_over:
        print(
            f"\nlibrary misses {library_count} exceed the --fail-over bound "
            f"{options.fail_over}",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
