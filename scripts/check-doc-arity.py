#!/usr/bin/env python3
"""Every `Type::method(..)` in a shipped sample is called with an argument count the API takes.

`tests/docs_are_current.rs` already requires each `Type::method` a sample names to exist in
`api/public-api.txt`. That catches a rename or a removal leaving the docs pointing at nothing,
and it explicitly does not check signatures -- so a method that gained or lost a parameter goes
on being documented with the old call shape, and nothing says so.

Compiling the samples would catch it and is DECLINED, for a reason recorded in the changelog and
enforced by a test: these files render on GitHub, where rustdoc's hidden `#` setup lines are
visible clutter, and making every five-line fragment a self-contained program buries the thing it
illustrates. This is the half of that gap reachable without changing how a single line renders.

Counting arguments in prose-embedded Rust is where this gets interesting. Four rules, each added
because it produced a WRONG count against the real documents rather than because it seemed
likely:

  1. Rust's trailing comma in a multi-line call is not an argument.
  2. A closure's parameter list `|input, invocation|` carries commas that separate PARAMETERS,
     at the same nesting depth as the call's own.
  3. String literals carry braces, angle brackets and escaped quotes -- `"forecast {\"city\":
     \"<name>\"}"` is not structure, and read as structure it throws off every later argument.
  4. A `//` comment inside a call is prose, and prose has commas. One comment in
     `TypedTool::new`'s handler carries two, which is how a four-argument call counted six.
     Its commas were handled; its opening slash was not, and that slash became the last
     non-space character seen -- which is the thing that decides whether the final comma was
     Rust's trailing comma or a separator. A sample ending `r, // required` counted one
     argument too many. `/` is treated as whitespace for that purpose, which is what it is.

A fifth case is skipped rather than counted: `AgenticNode::new(..)` is an elision in a fragment,
not a call with one argument.

Reading the baseline has two rules of its own, both added after they were found to be losing
call sites silently -- the failure that matters here, because an unresolvable name is skipped
rather than reported:

  * `const` and `async` sit between `pub` and `fn`. Matching only `pub fn ` skipped 80 const
    and 45 async functions, 5% of the public surface, and a sample calling one of them with
    the wrong argument count met no check at all.
  * A generic argument can itself be a path. Taking the last `::` segment before removing the
    generics read `AgenticBuilder<'a, polarstrike_agentic::protocol::TextAnswer>::text` as a
    method on `TextAnswer>`, so the table had no `AgenticBuilder::text` and the four shipped
    samples that call it resolved against nothing.

Between them those two cost six call sites -- 98 checked where 104 were checkable.

The check reports zero today; the samples are arity-correct. It is a regression gate, and it is
controlled -- adding an argument to a sample and removing one are both caught.
"""

import io
import os
import re
import sys

def count_args(s: str) -> int:
    """Arguments in a parenthesised list.

    Two rules were derived from the real samples, not guessed:
      * Rust's trailing comma in a multi-line call is not an argument.
      * A closure's parameter list `|a, b|` carries commas that separate PARAMETERS,
        not arguments, and sits at the same depth as the call's own commas.
    """
    depth = args = 0
    seen = False
    last = ""
    in_closure = False
    in_string = False
    escaped = False
    in_comment = False
    prev = ""
    earlier = ""
    for c in s:
        # A `//` comment inside a multi-line call is prose, and prose has commas. The one in
        # `TypedTool::new`'s handler ("read tenancy from `invocation`, never from `input`,
        # which the model wrote") carries two, which is how a four-argument call counted six.
        if in_comment:
            if c == "\n":
                in_comment = False
            prev = c
            continue
        if not in_string and c == "/" and prev == "/":
            in_comment = True
            prev = c
            continue
        earlier = prev
        prev = c
        # A catalog line like "forecast {\"city\": \"<name>\"}" carries braces, angle
        # brackets and escaped quotes. Counted as structure they push the depth around and
        # every argument after them is miscounted, which is how this check first reported a
        # four-argument call as six.
        if in_string:
            if escaped:
                escaped = False
            elif c == "\\":
                escaped = True
            elif c == '"':
                in_string = False
            continue
        if c == '"':
            in_string = True
            seen = True
            last = c
            continue
        if c == "|" and depth == 0:
            in_closure = not in_closure
        elif c in "([{<":
            depth += 1
        # `>` closes a generic, and it also ends `=>` and `->`. Treating those as closers
        # walks the depth below zero through a match arm, which both invents separators (a
        # comma met at a depth that wrongly reached zero) and hides real ones (a comma met at
        # a depth that went past it).
        #
        # Nothing in this repository was failing on it: `workflows.md`'s two
        # `AgenticNode::new` calls net out at the correct 6 either way, which is exactly why
        # it survived -- the arithmetic was wrong and the answer was right. A match shaped
        # slightly differently does not net out. `a, |x| match x { A => 1, _ => 2 }` counted
        # three arguments where it has two, before this line.
        elif c in ")]}" or (c == ">" and earlier not in "=-"):
            depth -= 1
        elif c == "," and depth == 0 and not in_closure:
            args += 1
        # `/` never ends a call, but it DID end `last`, and `last` is what decides
        # whether the final comma was Rust's trailing comma or a separator. A sample
        # whose last argument carried a `// required: ...` note therefore counted one
        # argument too many -- the comment's commas were already handled, its opening
        # slash was not. Treated as whitespace here, which is what it is.
        if not c.isspace() and c != "/":
            last = c
        if not c.isspace() and c != ",":
            seen = True
    if not seen:
        return 0
    return args if last == "," else args + 1

def strip_generics(path: str) -> str:
    """Drop every balanced `<...>` group, so a path inside a generic argument cannot be read
    as the owning type.

    `AgenticBuilder<'a, polarstrike_agentic::protocol::TextAnswer>::text` used to register as
    `TextAnswer>::text`, because the last `::` segment was taken before the generics were
    removed. The key was garbage, so `AgenticBuilder::text` was absent from the table and the
    four shipped samples that call it were never arity-checked -- silently, since an unknown
    name is skipped rather than reported.
    """
    out, depth = [], 0
    for c in path:
        if c == "<":
            depth += 1
        elif c == ">":
            depth = max(0, depth - 1)
        elif depth == 0:
            out.append(c)
    return "".join(out)


def expected_arities(baseline: str) -> dict:
    out = {}
    for line in baseline.splitlines():
        # `const` and `async` are part of the declaration, not the name. Matching only
        # `pub fn` skipped 80 const and 45 async functions -- 5% of the public surface --
        # and a doc calling one of them with the wrong argument count passed this gate.
        stripped = line.strip()
        m = re.match(
            r"pub (?:const |async |unsafe |default )*fn ([\w:<>, '&]+?)::(\w+)(?:<[^>]*>)?\(",
            stripped,
        )
        if not m:
            continue
        # Walk to the paren that closes the argument list rather than to the last one on the
        # line. A greedy `\((.*)\)` swallows the return type, and a return type may contain
        # parens: `-> Result<(T, ExtractReport), E>` made `Extractor::extract` read as four
        # arguments where it takes three, `Graph::topology` as two where it takes one, and
        # `PromptTemplate::render_reporting` as three where it takes two. Nothing failed,
        # because no sample happened to call those three in `Type::method` form -- the gate
        # was simply holding a number that would have rejected the correct call.
        start = stripped.index("(", m.end() - 1)
        depth, i = 0, start
        while i < len(stripped):
            if stripped[i] == "(":
                depth += 1
            elif stripped[i] == ")":
                depth -= 1
                if depth == 0:
                    break
            i += 1
        ty = strip_generics(m.group(1)).split("::")[-1]
        out.setdefault(f"{ty}::{m.group(2)}", set()).add(count_args(stripped[start + 1 : i]))
    return out

def call_sites(text: str):
    for block in re.findall(r"```rust[^\n]*\n(.*?)```", text, re.S):
        for m in re.finditer(r"\b([A-Z]\w+)::(\w+)\s*\(", block):
            i, depth = m.end(), 1
            while i < len(block) and depth:
                c = block[i]
                if c in "([{":
                    depth += 1
                elif c in ")]}":
                    depth -= 1
                i += 1
            inner = block[m.end():i - 1]
            # `Type::new(..)` is an elision in a fragment, not a call with one argument.
            if inner.strip() == "..":
                continue
            yield f"{m.group(1)}::{m.group(2)}", count_args(inner)

def check(root="."):
    expected = expected_arities(io.open(os.path.join(root, "api/public-api.txt"),
                                        encoding="utf-8", errors="replace").read())
    docs = [os.path.join(root, "README.md")] + [
        os.path.join(folder, f)
        for folder, _, files in sorted(os.walk(os.path.join(root, "docs")))
        for f in sorted(files)
        if f.endswith(".md")
    ]
    # Whether a named method EXISTS is not asked here: `every_documented_api_path_exists`
    # in tests/docs_are_current.rs already owns that question, and owns it correctly --
    # it walks back over a balanced generic list, so `AgenticBuilder<'a, ..>::text` resolves
    # to `AgenticBuilder`. One rule, one home. This file asks only about argument counts.
    resolvable = 0
    bad = []
    for p in docs:
        text = io.open(p, encoding="utf-8", errors="replace").read()
        for name, got in call_sites(text):
            if name not in expected:
                continue
            resolvable += 1
            if got not in expected[name]:
                bad.append((os.path.relpath(p, root), name, got, sorted(expected[name])))
    return resolvable, bad

def main() -> int:
    resolvable, bad = check()
    # A scan that resolves nothing agrees with every document, which is the failure mode this
    # repository keeps finding in its own gates.
    if resolvable < 50:
        print(
            f"only {resolvable} call sites resolved against api/public-api.txt -- the matcher "
            f"has gone stale, and a matcher that finds nothing passes while checking nothing.",
            file=sys.stderr,
        )
        return 1
    if bad:
        print(
            "these shipped samples call an API with an argument count it does not take:",
            file=sys.stderr,
        )
        for f, name, got, exp in bad:
            print(f"  {f}: {name} called with {got}, signature takes {sorted(exp)}", file=sys.stderr)
        return 1
    print(f"{resolvable} documented call sites match the arity of the API they name.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
