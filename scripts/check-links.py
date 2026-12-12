#!/usr/bin/env python3
"""Check every relative link and anchor in the Markdown files of this repository.

    python scripts/check-links.py

Anchors follow GitHub: lower case, spaces become dashes, punctuation goes, underscores stay.
A page in `docs/` must also be listed in `docs/SUMMARY.md`, and have a description.
"""

from __future__ import annotations

import os
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def without_code(text: str) -> str:
    return re.sub(r"^ *(`{3,})[^\n]*\n.*?^ *\1 *$", "", text, flags=re.S | re.M)


def anchors(text: str) -> set[str]:
    found: set[str] = set()
    for line in without_code(text).splitlines():
        heading = re.match(r"#{1,6} +(.+?) *#*$", line)
        if not heading:
            continue
        name = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading[1]).replace("`", "").replace("*", "")
        name = re.sub(r"[^\w\- ]", "", name.strip().lower()).replace(" ", "-")
        base, number = name, 0
        while name in found:
            number += 1
            name = f"{base}-{number}"
        found.add(name)
    return found


def main() -> int:
    docs = sorted((ROOT / "docs").rglob("*.md"))
    files = docs + sorted((ROOT / "examples").rglob("*.md")) + sorted(ROOT.glob("*.md"))
    known = {file: anchors(file.read_text(encoding="utf-8")) for file in files}
    wrong, links = [], 0
    for file in files:
        text = without_code(file.read_text(encoding="utf-8"))
        for target in re.findall(r"\]\(([^)\s]+)\)", text):
            if "://" in target or target.startswith("mailto:"):
                continue
            links += 1
            path, _, anchor = target.partition("#")
            where = Path(os.path.normpath(file.parent / path)) if path else file
            shown = f"{file.relative_to(ROOT).as_posix()}: {target}"
            if not where.exists():
                wrong.append(shown + " (no such file)")
            elif anchor and where in known and anchor not in known[where]:
                wrong.append(shown + " (no such heading)")
    contents = (ROOT / "docs" / "SUMMARY.md").read_text(encoding="utf-8")
    for page in docs:
        name = page.relative_to(ROOT / "docs").as_posix()
        if name == "SUMMARY.md":
            continue
        if f"]({name})" not in contents:
            wrong.append(f"docs/{name} is not in docs/SUMMARY.md")
        if not page.read_text(encoding="utf-8").startswith("<!-- description: "):
            wrong.append(f"docs/{name} has no description")
    if links < 200:
        wrong.append(f"only {links} links were found, so the scan itself is broken")
    for line in wrong:
        print(line, file=sys.stderr)
    print(f"{links} links in {len(files)} files, {len(wrong)} wrong.")
    return bool(wrong)


if __name__ == "__main__":
    raise SystemExit(main())
