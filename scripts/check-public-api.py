#!/usr/bin/env python3
"""Hold the crate's public surface to its committed baseline, and its features to additivity.

Why this exists
---------------
`api/public-api.txt` is the mechanism behind the first promise in STABILITY.md: an API change
cannot land silently, because the change that makes one also has to change that file, and the
change shows up in review as added and removed lines. That only holds while something
regenerates the surface and compares it. This script is that something.

It checks two things:

1. **Features are additive.** Every item of the kernel surface (`--no-default-features`)
   must also exist under `--all-features`. That is what makes a single all-features baseline
   sufficient: a rename in kernel-only code shows up in its diff. Compiling both
   configurations would not catch a feature that CHANGED a signature rather than adding one.
2. **The baseline is current.** The all-features surface must equal `api/public-api.txt`
   line for line. A removed or changed line is a breaking change and belongs in
   `CHANGELOG.md` under **Changed** with a migration note; a purely added line is additive.

Usage
-----
    python3 scripts/check-public-api.py            # check; exit 1 on any finding
    python3 scripts/check-public-api.py --update   # rewrite the baseline after an intended change

Needs the pinned nightly below (rustdoc JSON is nightly-only) and `cargo install cargo-public-api`.
The library itself builds on stable.

The nightly is pinned because each nightly may print the same API differently (a renamed `Arc`
path, a new auto trait on every type). Against a floating `nightly` the baseline would fail on
a day the code did not change. Moving the pin is a deliberate change: update NIGHTLY, run
`--update`, and check the diff is formatting only.
"""

from __future__ import annotations

import argparse
import difflib
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
BASELINE = ROOT / "api" / "public-api.txt"
NIGHTLY = "nightly-2026-12-11"


def surface(*features: str) -> list[str]:
    """The simplified public surface for one feature configuration, one item per line."""
    command = ["cargo", f"+{NIGHTLY}", "public-api", *features, "--simplified"]
    try:
        finished = subprocess.run(
            command,
            cwd=ROOT,
            capture_output=True,
            # rustdoc writes UTF-8 on every platform; decoding with the locale's codec would
            # turn any non-ASCII item into mojibake on Windows and report a false diff.
            encoding="utf-8",
            check=False,
        )
    except FileNotFoundError:
        sys.exit("cargo is not on PATH")
    if finished.returncode != 0:
        sys.stderr.write(finished.stderr)
        sys.exit(
            f"`{' '.join(command)}` failed. It needs a nightly toolchain "
            f"(`rustup toolchain install {NIGHTLY}`) and `cargo install cargo-public-api`."
        )
    lines = finished.stdout.splitlines()
    if len(lines) < 100:
        sys.exit(
            f"`{' '.join(command)}` printed only {len(lines)} lines. A surface that small means "
            "the tool printed something other than the API, and comparing it would prove nothing."
        )
    return lines


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument(
        "--update",
        action="store_true",
        help="write the current all-features surface to api/public-api.txt after the checks",
    )
    args = parser.parse_args()

    everything = surface("--all-features")
    kernel = surface("--no-default-features")

    kernel_only = sorted(set(kernel) - set(everything))
    if kernel_only:
        print("Items exist in the kernel surface but not under --all-features, so enabling a")
        print("feature removes or changes them. STABILITY.md promises features are additive:")
        for item in kernel_only:
            print(f"  {item}")
        return 1
    print(f"features are additive: all {len(kernel)} kernel items exist under --all-features")

    if args.update:
        BASELINE.write_text("\n".join(everything) + "\n", encoding="utf-8", newline="\n")
        print(f"wrote {BASELINE.relative_to(ROOT)} ({len(everything)} lines)")
        return 0

    committed = BASELINE.read_text(encoding="utf-8").splitlines()
    if committed == everything:
        print(f"the public API matches {BASELINE.relative_to(ROOT)} ({len(everything)} lines)")
        return 0

    sys.stdout.writelines(
        line + "\n"
        for line in difflib.unified_diff(
            committed, everything, "api/public-api.txt (committed)", "current surface", lineterm=""
        )
    )
    print()
    print("The public API changed and api/public-api.txt was not updated. If the change is")
    print("intended, run `python3 scripts/check-public-api.py --update` and add the CHANGELOG")
    print("entry the diff calls for: a removed or changed line is a breaking change.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
