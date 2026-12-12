#!/usr/bin/env python3
"""Write the API pages in `docs/reference/api/` from the comments in `src/`.

The comment above each public item is the only place where it is explained. docs.rs shows it, and
this script turns the same text into pages, so the two cannot differ.

    python scripts/api-reference.py           # write the pages
    python scripts/api-reference.py --check   # fail if a page differs from the source

Every public item has to appear on a page. The script fails if a source file is in no page, if an
item has no comment, or if a link in a comment leads nowhere.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "docs" / "reference" / "api"
GUIDES = "../../"

# file name, title, what the page is for, source files, guides to read next
PAGES: list[tuple[str, list[tuple[str, str, str, list[str], list[tuple[str, str]]]]]] = [
    ("Run a model", [
        ("build-and-ask", "Build and ask", "Assemble a run, ask a question and get the result",
         ["agentic_runner"], [("Quickstart", "get-started/quickstart.md"), ("Return a typed conclusion", "get-started/typed-conclusions.md")]),
        ("runner-and-outcomes", "Runner and outcomes", "Run a session to its end, and every way it can end",
         ["runner"], [("Outcomes, events and errors", "reference/outcomes.md"), ("Stream a run", "running/streaming.md")]),
        ("sessions", "Sessions", "Move a run forward yourself, store it and continue it later",
         ["session"], [("Drive the loop yourself", "running/drive-the-loop.md"), ("Pause, resume and cancel", "running/pause-and-resume.md")]),
        ("limits-and-prices", "Limits and prices", "The limits of a run, what models cost and why a run stopped",
         ["bounds"], [("Budgets and honest stops", "concepts/budgets.md"), ("Control spending", "running/spending.md")]),
        ("spend-ledger", "Spend ledger", "One budget for many runs",
         ["ledger"], [("Control spending", "running/spending.md")]),
    ]),
    ("Give it tools", [
        ("tools", "Tools", "The tool trait, the registry, and who a run acts for",
         ["tool/mod"], [("Build tools", "tools/tools.md"), ("Control what a tool may do", "security/permissions-and-effects.md")]),
        ("typed-tools-and-delegates", "Typed tools and delegates", "A tool from a function, and a tool that is a run of its own",
         ["tool/typed", "tool/delegate"], [("Add a tool", "get-started/add-a-tool.md"), ("Delegate to a specialist", "tools/delegation.md")]),
        ("mcp-tools", "MCP tools", "Tools from an MCP server, allowed one by one",
         ["mcp"], [("Use tools from an MCP server", "tools/mcp.md")]),
    ]),
    ("Prompts and conclusions", [
        ("protocol-and-conclusions", "Protocol and conclusions", "How a reply is read, and how you describe your own result",
         ["protocol"], [("Reply protocol", "reference/protocol.md"), ("Return a typed conclusion", "get-started/typed-conclusions.md")]),
        ("extractor", "Extractor", "Turn a text into a value of your own type",
         ["extract"], [("Extract structured data", "data/extraction.md")]),
        ("prompts-and-templates", "Prompts and templates", "Build a prompt from trusted and untrusted parts",
         ["prompt", "template"], [("Compose prompts", "data/prompts.md")]),
        ("messages-and-attachments", "Messages and attachments", "The messages of a conversation, with images and documents",
         ["message"], [("Send images and documents", "models/images-and-documents.md"), ("Hold a conversation", "data/conversations.md")]),
        ("fences-and-scanners", "Fences and scanners", "Mark untrusted text, find suspicious phrases and split long documents",
         ["content"], [("Protect a run from hostile content", "security/hostile-content.md")]),
        ("context-window", "Context window", "Shorten a conversation that grows too long",
         ["context"], [("Hold a conversation", "data/conversations.md")]),
        ("secrets", "Secrets", "Keep keys out of logs and error messages",
         ["secret"], [("Protect your keys", "security/protect-your-keys.md")]),
    ]),
    ("Models", [
        ("providers", "Providers", "What every provider does, what it receives and what it returns",
         ["provider/mod"], [("Connect a model", "models/providers.md"), ("Write your own provider", "models/write-a-provider.md")]),
        ("provider-types", "Provider types", "OpenAI-style servers, Anthropic, Gemini and Azure OpenAI",
         ["provider/openai", "provider/anthropic", "provider/gemini", "provider/azure"],
         [("Connect a model", "models/providers.md"), ("Use Anthropic, Gemini or Azure", "models/native-providers.md")]),
        ("known-endpoints", "Known endpoints", "Functions that fill in the address of a known service",
         ["provider/known"], [("Connect a model", "models/providers.md")]),
        ("retry-fallback-and-cache", "Retry, fallback, rate limit and cache", "Wrappers that make a provider more reliable or cheaper",
         ["provider/retry", "provider/fallback", "provider/rate_limit", "provider/cache"],
         [("Survive outages", "models/resilience.md"), ("Save money with caching", "models/caching.md")]),
    ]),
    ("Data", [
        ("embeddings", "Embeddings", "Turn text into vectors and compare them",
         ["embedding"], [("Answer from your documents", "data/retrieval.md")]),
        ("notes-and-recall", "Memory", "Notes that a run leaves for later runs",
         ["memory"], [("Give a run memory", "data/memory.md")]),
        ("search-and-documents", "Retrieval", "Let a model search in your documents",
         ["retriever"], [("Answer from your documents", "data/retrieval.md")]),
    ]),
    ("Workflows", [
        ("workflow-graphs", "Workflow graphs", "Build a workflow from steps and connections",
         ["graph/mod", "graph/build", "graph/presets"], [("Build a workflow", "workflows/build-a-workflow.md")]),
        ("workflow-steps", "Workflow steps", "The kinds of steps, and how a step handles failures",
         ["graph/node"], [("Build a workflow", "workflows/build-a-workflow.md"), ("Handle failures", "workflows/handle-failures.md")]),
        ("running-a-workflow", "Running a workflow", "Run a workflow, limit it, pause it and continue it",
         ["graph/runner", "graph/session"],
         [("Limit and record a workflow", "workflows/limit-and-record-a-workflow.md"), ("Wait for a person", "workflows/wait-for-a-person.md")]),
    ]),
    ("Records and quality", [
        ("records-and-usage", "Records", "What the record of a run contains, and where it is stored",
         ["record", "step"], [("Keep a record of every step", "operate/records.md"), ("Records and usage", "reference/record-fields.md")]),
        ("evaluations", "Evaluation", "Test the quality of answers and stop a build that makes them worse",
         ["eval"], [("Test and evaluate", "operate/evaluation.md")]),
        ("tracing-names", "Tracing", "Spans and their names for your monitoring",
         ["telemetry"], [("Go to production", "operate/production.md")]),
    ]),
]

# Modules whose items are reached through another path than their file.
PUBLIC = {"graph::build": "graph", "graph::runner": "graph", "graph::session": "graph"}
NOT_PUBLIC = {"testing", "warning_capture"}

# The types a page begins with. The others follow in the order of the source, errors last.
FIRST = ["AgenticBuilder", "Runner", "RunContext", "RunOutcome", "AgenticSession", "Turn", "Bounds", "SpendLedger", "Tool",
         "ToolRegistry", "Caller", "TypedTool", "DelegateTool", "McpToolset", "McpTool", "McpClient", "FinishSpec", "TextAnswer",
         "JsonProtocol", "Extractor", "SystemPromptBuilder", "GroundingBuilder", "PromptTemplate", "Message", "Attachment",
         "Fence", "MarkerScanner", "Provenance", "EvidenceCompactor", "TranscriptWindow", "SecretString", "Provider",
         "ChatParams", "ChatReply", "OpenAiCompat", "RetryProvider", "FallbackProvider", "CachedProvider", "Embedder",
         "MemoryStore", "RecallTool", "Retriever", "RetrievalTool", "Graph", "GraphBuilder", "GraphState", "FnNode", "AgenticNode",
         "SubgraphNode", "GraphRunner", "GraphOutcome", "GraphBounds", "GraphSession", "GraphTurn", "GraphCheckpoint",
         "Recorder", "StepRecord", "Usage", "evaluate", "EvalCase", "Judge", "Evaluation", "Gate"]


# --- reading the source -------------------------------------------------------------------------

def blank(text: str) -> str:
    """The source with strings, characters and comments blanked out. Line breaks stay."""
    out, at = [], 0
    comment, raw = re.compile(r"//[^\n]*"), re.compile(r'b?r(#*)"')
    string = re.compile(r'"(?:\\.|[^"\\])*"', re.S)
    char = re.compile(r"'(?:\\(?:u\{[0-9a-fA-F]+\}|x..|.)|[^'\\\n])'")
    while at < len(text):
        if hit := comment.match(text, at):
            out.append(" " * len(hit[0]))
            at = hit.end()
            continue
        hit = raw.match(text, at)
        if hit and (at == 0 or not (text[at - 1].isalnum() or text[at - 1] == "_")):
            end = text.index('"' + hit[1], hit.end()) + 1 + len(hit[1])
        elif hit := string.match(text, at) or char.match(text, at):
            end = hit.end()
        else:
            out.append(text[at])
            at += 1
            continue
        out.append(re.sub(r"[^\n]", "_", text[at:end]))
        at = end
    return "".join(out)


class Item:
    def __init__(self, name, kind, owner, sig, doc, attrs, parent=None, default=False):
        self.name, self.kind, self.owner, self.sig = name, kind, owner, sig
        self.doc, self.attrs, self.parent, self.default = doc, attrs, parent, default
        self.module = self.page = self.anchor = ""

    @property
    def path(self) -> str:
        return (self.owner + "::" if self.owner else "") + self.name


def impl_header(header: str) -> tuple[str | None, str]:
    """The trait, if there is one, and the type of an `impl` line, with its generics."""
    rest = re.sub(r"^(unsafe )?impl\s*", "", header)
    if rest.startswith("<"):
        depth = 0
        for at, ch in enumerate(rest):
            depth += (ch == "<") - (ch == ">" and rest[at - 1] != "-")
            if depth == 0:
                rest = rest[at + 1:].strip()
                break
    rest = re.split(r"\s+where\b|\s*\{", rest)[0].strip()
    trait = re.match(r"([\w:]+(?:<.*?>)?) for ", rest)
    return (trait[1], rest[trait.end():]) if trait else (None, rest)


def parse(path: Path) -> tuple[list[Item], list[str]]:
    """The public items of a file in order, and the text at its top."""
    text = path.read_text(encoding="utf-8")
    lines, code = text.split("\n"), blank(text).split("\n")
    for at, line in enumerate(lines):
        following = lines[at + 1] if at + 1 < len(lines) else ""
        if re.match(r"mod tests\b", line) or (line.startswith("#[cfg(test)]") and re.match(r"(pub\(crate\) )?mod ", following)):
            lines = lines[:at]
            break
    top = [line[4:] if line.startswith("//! ") else line[3:] for line in lines if line.startswith("//!")]
    items: list[Item] = []
    stack: list[tuple[int, str, str, str]] = []  # depth, kind, name, full type
    depth = at = 0
    doc: list[str] = []
    attrs: list[str] = []

    def signature() -> list[str]:
        taken, balance = [], 0
        for number in range(at, min(at + 60, len(lines))):
            taken.append(lines[number])
            for column, ch in enumerate(code[number]):
                balance += (ch in "([") - (ch in ")]")
                if ch in "{;" and balance == 0:
                    taken[-1] = lines[number][:column].rstrip()
                    return taken
        return taken

    def add(name, kind, owner, sig, parent=None, default=False):
        if not any("doc(hidden)" in a for a in attrs):
            items.append(Item(name, kind, owner, sig, doc, attrs, parent, default))

    while at < len(lines):
        line = lines[at].strip()
        if line.startswith("///"):
            doc = doc + [line[4:] if line.startswith("/// ") else line[3:]]
            at += 1
            continue
        if line.startswith("#["):
            attr = line
            balance = code[at].count("[") - code[at].count("]")
            while balance > 0:
                at += 1
                attr += " " + lines[at].strip()
                balance += code[at].count("[") - code[at].count("]")
            attrs = attrs + [attr]
            at += 1
            continue
        if not line or line.startswith("//"):
            if not line:
                doc, attrs = [], []
            at += 1
            continue
        while stack and stack[-1][0] >= depth:
            stack.pop()
        around = stack[-1] if stack else None
        found = re.match(r"pub (?:const |async |unsafe )*(struct|enum|trait|fn|const|type|mod|static) (\w+)", line)
        if found and (around is None or around[1] == "mod"):
            kind, name = found[1], found[2]
            owner = around[2] if around else ""
            if kind == "const":
                add(name, "const", owner, [line])
            elif kind != "mod":
                add(name, kind, owner, signature())
            elif line.endswith("{"):
                add(name, "mod", owner, [line])
            if kind in ("struct", "enum", "trait", "mod"):
                stack.append((depth, kind, name, name))
        elif around is None and re.match(r"(unsafe )?impl\b", line):
            header = line
            first = at
            while "{" not in code[first]:
                first += 1
                header += " " + lines[first].strip()
            trait, full = impl_header(header)
            stack.append((depth, "implfor" if trait else "impl", re.match(r"(?:\w+::)*(\w+)", full)[1], full))
            at = first
        elif around is None and re.match(r"(pub\(crate\) )?mod \w+ \{", line):
            stack.append((depth, "private", "", ""))
        elif around and around[0] == depth - 1:
            _, kind, owner, full = around
            if kind == "impl" and (hit := re.match(r"pub (?:(const) (\w+):|(?:const |async |unsafe )*fn (\w+))", line)):
                if hit[1]:
                    add(hit[2], "const", owner, [line], full)
                else:
                    add(hit[3], "fn", owner, signature(), full)
            elif kind == "trait" and (hit := re.match(r"(?:const |async |unsafe )*(fn|type|const) (\w+)", line)):
                sig = signature()
                last = code[at + len(sig) - 1]
                add(hit[2], "method" if hit[1] == "fn" else "assoc", owner, sig, full, "{" in last)
            elif kind == "struct" and (hit := re.match(r"pub (\w+):", line)):
                add(hit[1], "field", owner, [line])
            elif kind == "enum" and (hit := re.match(r"[A-Z]\w*", line)):
                add(hit[0], "variant", owner, [line])
                if code[at].rstrip().endswith("{"):
                    stack.append((depth, "variant", owner + "::" + hit[0], ""))
            elif kind == "variant" and (hit := re.match(r"(?:#\[\w+\] )?(\w+):", line)):
                add(hit[1], "vfield", owner, [line])
        doc, attrs = [], []
        depth += code[at].count("{") - code[at].count("}")
        at += 1
    return items, top


# --- the index of everything that has a page -----------------------------------------------------

SOURCES = {p.relative_to(ROOT / "src").with_suffix("").as_posix(): p for p in sorted((ROOT / "src").rglob("*.rs"))}
PARSED: dict[str, tuple[list[Item], list[str]]] = {}
INDEX: dict[str, list[Item]] = {}


def module_of(source: str) -> str:
    module = source.removesuffix("/mod").replace("/", "::")
    return PUBLIC.get(module, module)


def fail(problem: str) -> None:
    sys.exit(f"api-reference: {problem}")


def load() -> None:
    covered = {source for _, pages in PAGES for page in pages for source in page[3]}
    if missing := set(SOURCES) - covered - NOT_PUBLIC - {"lib"}:
        fail(f"no page covers {sorted(missing)}")
    for _, pages in PAGES:
        for name, _, _, sources, _ in pages:
            for source in sources:
                items, top = PARSED[source] = parse(SOURCES[source])
                for item in items:
                    if not item.doc:
                        fail(f"src/{source}.rs: `{item.path}` has no comment")
                    item.module, item.page = module_of(source), name
                    INDEX.setdefault(item.path, []).append(item)


def slug(label: str) -> str:
    """The anchor GitHub gives a heading."""
    return re.sub(r"\s", "-", re.sub(r"[^\w\s-]", "", label.lower()).strip())


def resolve(label: str, target: str | None, item: Item | None, source: str) -> Item | None:
    """The item a link in a comment means, the way rustdoc resolves it."""
    path = re.sub(r"\(\)$", "", re.sub(r"^\w+@", "", (target or label).strip("`")))
    module = module_of(source)
    if path.startswith("Self::"):
        owner = item.path if item and item.kind in ("struct", "enum", "trait") else (item.owner.split("::")[0] if item else "")
        path = owner + path[4:]
    path = re.sub(r"^(crate|super)::", "", path)
    candidates = INDEX.get(path, [])
    parts = path.split("::")
    for cut in range(1, len(parts)):
        if candidates:
            break
        prefix, rest = "::".join(parts[:cut]), "::".join(parts[cut:])
        candidates = [i for i in INDEX.get(rest, []) if i.module == prefix or i.module.endswith("::" + prefix)]
    here = [i for i in candidates if i.module == module] or candidates
    functions = [i for i in here if i.kind in ("fn", "method")]
    return (functions or here or [None])[0]


def links(text: str, item: Item | None, source: str, page: str) -> str:
    """Turn the links of rustdoc into links between these pages."""
    def one(hit: re.Match) -> str:
        label, target = hit[1], hit[2]
        if target and re.match(r"https?://", target):
            return hit[0]
        found = resolve(label, target, item, source)
        if not found:
            if target is None and not label.startswith("`"):
                return hit[0]
            fail(f"src/{source}.rs: {item.path if item else 'the top'}: {hit[0]} leads nowhere")
        if found is item:
            return label
        return f"[{label}]({'' if found.page == page else found.page + '.md'}#{found.anchor})"
    return re.sub(r"\[(`[^`]+`|[^`\]\[]+)\](?:\(((?:[^()]|\(\))+)\))?", one, text)


# --- writing a page ------------------------------------------------------------------------------

def body(doc: list[str], item: Item | None, source: str, page: str) -> list[str]:
    """A comment as paragraphs. Lines rustdoc hides are left out of the examples."""
    out: list[str] = []
    paragraph: list[str] = []
    lead = ""

    def close() -> None:
        nonlocal lead
        if paragraph:
            text = paragraph[0]
            for line in paragraph[1:]:  # a list and a table keep their lines
                text += ("\n" if re.match(r"\* |- |\d+\. |\|", line) else " ") + line.strip()
            out.append(lead + links(text, item, source, page))
            paragraph.clear()
            lead = ""

    inside: list[str] | None = None
    for line in doc:
        if line.startswith("```"):
            if inside is None:
                close()
                inside = ["```text" if line == "```text" else "```rust,ignore"]
            else:
                out.append("\n".join(inside + ["```"]).replace("```rust,ignore\n\n", "```rust,ignore\n"))
                inside = None
        elif inside is not None:
            if inside[0] == "```text" or not re.match(r"\s*# |\s*#$", line):
                inside.append(line)
        elif line.startswith("# "):
            close()
            lead = {"# Errors": "**Errors.** ", "# Panics": "**Panics.** "}.get(line, "")
        elif not line:
            close()
        else:
            paragraph.append(line)
    close()
    return out


def cell(doc: list[str], item: Item, source: str, page: str) -> str:
    return " ".join(p for p in body(doc, item, source, page) if not p.startswith("```")).replace("|", "\\|")


def code(text: str) -> str:
    return "`" + text.replace("|", "\\|") + "`"


def declared(item: Item) -> str:
    """The type of a field, or the value of a constant."""
    line = re.sub(r"^(?:#\[\w+\] )?(?:pub )?(?:const )?\w+:\s*", "", item.sig[0].strip())
    return line.split(" = ")[0].rstrip(",;{ ") if item.kind != "const" else line.rstrip(";")


def signature(item: Item) -> str:
    indent = len(item.sig[0]) - len(item.sig[0].lstrip())
    text = "\n".join(line[indent:] if line[:indent].isspace() or not indent else line for line in item.sig).rstrip()
    text = re.sub(r"\bmut self\b", "self", text)
    if item.parent and item.kind == "fn":
        text = re.sub(r"\bSelf\b(?!::)", lambda _: item.parent, text)
    return f"```rust,ignore\n{text}\n```"


def first_sentence(item: Item, source: str, page: str) -> str:
    text = links(" ".join(item.doc[: item.doc.index("")] if "" in item.doc else item.doc), item, source, page)
    return re.split(r"(?<=[a-z`)\]])\. ", text)[0].rstrip(".").replace("|", "\\|")


def table(head: list[str], rows: list[list[str]]) -> str:
    return "\n".join("| " + " | ".join(row) + " |" for row in [head, ["---"] * len(head), *rows])


def has_table(item: Item) -> bool:
    return any(line.startswith("|") for line in item.doc)


def headings(sources: list[str]) -> list[tuple[str, int, str, Item]]:
    """What gets a heading: source, level, label and item, the most important first."""
    groups = []
    for source in sources:
        items, _ = PARSED[source]
        for item in items:
            if item.owner == "" and (item.kind != "const" or has_table(item)):
                members = [i for i in items if i.owner == item.name and i.kind in ("fn", "method")] if item.kind in ("struct", "enum", "trait") else []
                groups.append([(source, 2, item.name, item)] + [(source, 3, i.name, i) for i in members])
    groups.sort(key=lambda g: FIRST.index(g[0][2]) if g[0][2] in FIRST else 1001 if g[0][2].endswith("Error") else 1000)
    return [row for group in groups for row in group]


def anchor_page(name: str, title: str, sources: list[str]) -> None:
    used = {slug(title)}

    def take(label: str) -> str:
        base = anchor = slug(label)
        number = 0
        while anchor in used:
            number += 1
            anchor = f"{base}-{number}"
        used.add(anchor)
        return anchor

    for _, _, label, item in headings(sources):
        item.anchor = take(label)
    for source in sources:
        items, _ = PARSED[source]
        for item in items:  # shown in a table, so a link goes to the type around it
            if not item.anchor:
                holder = item.owner.split("::")[0]
                around = next((i for i in items if i.owner == "" and i.name == holder and i is not item), None)
                item.anchor = around.anchor if around else "constants"


def head(description: str) -> str:
    return f"<!-- description: {description} -->\n<!-- tags: polarstrike-agentic, API -->"


def write_page(name: str, title: str, purpose: str, sources: list[str], guides: list[tuple[str, str]]) -> str:
    out = [head(purpose + "."), f"# {title}"]
    # A private module has a text for the people who change it, not for this page.
    modules = [s for s in sources if s.replace("/", "::") not in PUBLIC]
    if len(modules) < 2:
        out.append(f"`polarstrike_agentic::{module_of(sources[0])}`")
        out += body(PARSED[modules[0]][1], None, modules[0], name) if modules else [purpose + "."]
    else:
        out.append(purpose + ".")
        out.append(table(["Module", "What it contains"], [
            [f"`polarstrike_agentic::{module_of(s)}`", " ".join(body(PARSED[s][1], None, s, name))] for s in modules]))
    if sources == ["mcp"]:
        out.append("This module needs the feature `mcp`.")
    rows = [[f"[`{label}`](#{item.anchor})", first_sentence(item, source, name)]
            for source, level, label, item in headings(sources) if level == 2]
    if len(rows) > 1:
        out.append(table(["Name", "What it is for"], rows))
    for source, level, label, item in headings(sources):
        items = PARSED[source][0]
        out.append("#" * level + " " + label)
        if item.kind in ("fn", "method", "type"):
            out.append(signature(item))
        if any('feature = "schema"' in a for a in item.attrs):
            out.append("It needs the feature `schema`.")
        if item.kind == "mod":
            out.append(f"`polarstrike_agentic::{item.module}::{item.name}`" if item.module else "")
        out += body(item.doc, item, source, name)
        if item.kind == "method":
            out.append("It has a default, so you can leave it out." if item.default else "You have to write it yourself.")
        if level == 3:
            continue
        mine = [i for i in items if i.owner == item.name]
        if item.kind == "enum":
            def shown(variant: Item) -> str:
                fields = [i.name for i in items if i.owner == f"{item.name}::{variant.name}"]
                line = re.sub(r"#\[\w+\] ?", "", variant.sig[0].strip()).rstrip(",{ ")
                line = line.split(" = ")[0]
                return code(f"{variant.name} {{ {', '.join(fields)} }}" if fields else line)
            out.append(table(["Case", "What it means"],
                             [[shown(v), cell(v.doc, v, source, name)] for v in mine if v.kind == "variant"]))
            inner = [i for i in items if i.kind == "vfield" and i.owner.startswith(item.name + "::")]
            if inner:
                out.append(table(["Field", "Type", "What it holds"],
                                 [[code(i.owner.split("::")[1] + "." + i.name), code(declared(i)), cell(i.doc, i, source, name)] for i in inner]))
        if fields := [i for i in mine if i.kind == "field"]:
            out.append(table(["Field", "Type", "What it holds"],
                             [[code(i.name), code(declared(i)), cell(i.doc, i, source, name)] for i in fields]))
        if types := [i for i in mine if i.kind == "assoc"]:
            out.append(table(["Type", "What it is"], [[code(i.name), cell(i.doc, i, source, name)] for i in types]))
        if constants := [i for i in mine if i.kind == "const"]:
            label = item.name + "::" if item.kind != "mod" else ""
            out.append(table(["Constant", "What it is"], [[code(label + i.name), cell(i.doc, i, source, name)] for i in constants]))
    constants = [(s, i) for s in sources for i in PARSED[s][0] if i.kind == "const" and i.owner == "" and not has_table(i)]
    if constants:
        out += ["## Constants", table(["Constant", "Type", "What it is"], [
            [code((module_of(s).split("::")[-1] + "::" if len(sources) > 1 else "") + i.name),
             code(declared(i).split(" = ")[0]), cell(i.doc, i, s, name)] for s, i in constants])]
    if guides:
        out += ["## Next steps", "\n".join(f"* [{label}]({GUIDES}{path})" for label, path in guides)]
    return "\n\n".join(part for part in out if part) + "\n"


def write_index() -> str:
    out = [head("Every public type and function, what it does and when to use it."),
           "# API reference",
           "Every public type and function of the package, with its fields, its errors and an example where one helps. "
           "The text is the same as on [docs.rs](https://docs.rs/polarstrike-agentic), because both come from the comments in the source.",
           "Most of it can be imported at once:",
           "```rust,ignore\nuse polarstrike_agentic::prelude::*;\n```",
           "If you want to learn how something works, start with the guides. Come here when you know the name and want the details."]
    for group, pages in PAGES:
        out += [f"## {group}", table(["Page", "What it covers"], [[f"[{title}]({name}.md)", purpose] for name, title, purpose, _, _ in pages])]
    return "\n\n".join(out) + "\n"


def main() -> None:
    load()
    for _, pages in PAGES:
        for name, title, _, sources, _ in pages:
            anchor_page(name, title, sources)
    written = {"README.md": write_index()}
    contents = (ROOT / "docs" / "SUMMARY.md").read_text(encoding="utf-8")
    for _, pages in PAGES:
        for name, title, *_ in pages:
            if f"[{title}](reference/api/{name}.md)" not in contents:
                fail(f"docs/SUMMARY.md does not list [{title}](reference/api/{name}.md)")
    for _, pages in PAGES:
        for name, title, purpose, sources, guides in pages:
            written[name + ".md"] = write_page(name, title, purpose, sources, guides)
    on_disk = {p.name for p in OUT.glob("*.md")} if OUT.is_dir() else set()
    if "--check" in sys.argv:
        wrong = sorted(n for n, text in written.items() if n not in on_disk or (OUT / n).read_text(encoding="utf-8") != text)
        wrong += sorted(on_disk - set(written))
        if wrong:
            fail(f"these pages differ from the source, run the script without --check: {', '.join(wrong)}")
        print(f"{len(written)} API pages match the source.")
        return
    OUT.mkdir(parents=True, exist_ok=True)
    for old in on_disk - set(written):
        (OUT / old).unlink()
    for name, text in written.items():
        (OUT / name).write_text(text, encoding="utf-8", newline="\n")
    print(f"{len(written)} API pages, {sum(map(len, INDEX.values()))} public items.")


if __name__ == "__main__":
    main()
