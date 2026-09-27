#!/usr/bin/env bash
# Verify that every checked FIX entry in the audit ledger cites at least one
# commit that actually changed the file(s) the finding names.
#
# A disposition is only truthful if every file the finding names was changed
# by a commit it cites. Partial coverage is still a false claim: the fix has to
# land where the finding says it does. Citing a bookkeeping commit
# ("record ...") or a documentation-only commit makes the ledger claim a fix
# that never happened, so this gate fails closed.
#
# Entries whose remaining cited files are explicitly annotated on the same
# line as "fix site", "standing proof", or "unchanged" (unchanged surrounding
# evidence, a pre-existing API, or standing proof) are accepted: the line then
# states which file the fix landed in and which file is only context.
#
# The gate fails closed in three more cases, because each one used to print
# PASS while verifying nothing: a ledger whose entries no longer match the
# pattern (zero entries checked), a base ledger that cannot be read (the
# append-only preservation check never ran), and a citation whose only paths
# are root-level files, which the old separator-only filter dropped from the
# file set entirely.
#
# Usage: bash scripts/check-ledger-attribution.sh [ledger-path]
# Exit:  0 all FIX entries attributed; 1 at least one check did not hold.
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root" || exit 1

ledger="${1:-.pi-glla/audit-loop/findings.md}"
if [ ! -f "$ledger" ]; then
  echo "ledger not found: $ledger" >&2
  exit 1
fi

python3 - "$ledger" <<'PY'
import os
import re
import subprocess
import sys

ledger = sys.argv[1]
ledger_lines = open(ledger).read().splitlines()
# FIX lines: "- [x] FIX: <desc> (<files>) — <disposition>"
pat = re.compile(r"^- \[x\] FIX: (.*?)\(([^)]*)\) — (.*)$")
context_markers = ("fix site", "standing proof", "unchanged")


# A citation names a real repository file when it carries a separator, is a
# manifest, or is a root-level name this checkout actually has (`.gitignore`,
# `.gitattributes`, extensionless build inputs). Requiring a separator or a
# `.toml` suffix emptied the file set for every root-level citation, so those
# entries reached `missing` as the empty set and passed while checking
# nothing. The same predicate filters each commit's file list, so a commit
# that touched a root file still counts as having touched it.
def is_cited_path(part: str) -> bool:
    if not part or any(char.isspace() for char in part):
        return False
    if "/" in part or part.endswith(".toml"):
        return True
    return os.path.exists(part)


checked = decided = unchecked = 0
unverified: list[str] = []
context_only: list[str] = []
failures: list[str] = []

for lineno, line in enumerate(ledger_lines, 1):
    if line.startswith("- [ ]"):
        unchecked += 1
    if "DECIDED" in line and line.startswith("- [x]"):
        decided += 1
    m = pat.match(line)
    if not m:
        continue
    checked += 1
    desc, refs, disposition = m.groups()

    files = set()
    for part in refs.split(","):
        path = part.strip().rsplit(":", 1)[0]  # drop the line range
        if is_cited_path(path):
            files.add(path)
    commits = re.findall(r"\b([0-9a-f]{7,8})\b", disposition)

    if not commits:
        unverified.append(f"L{lineno}: {desc[:80]}\n      cites no commit")
        continue

    touched: set[str] = set()
    for commit in commits:
        if subprocess.run(
            ["git", "cat-file", "-e", f"{commit}^{{commit}}"],
            capture_output=True,
        ).returncode != 0:
            unverified.append(
                f"L{lineno}: {desc[:80]}\n      cites unknown commit {commit}"
            )
            continue
        names = subprocess.run(
            ["git", "show", "--format=", "--name-only", commit],
            capture_output=True,
            text=True,
        ).stdout.split()
        touched |= {p for p in names if is_cited_path(p)}

    missing = files - touched
    if not missing:
        continue

    if missing != files and any(
        marker in disposition for marker in context_markers
    ):
        context_only.append(
            f"L{lineno}: {desc[:80]} (context: {', '.join(sorted(missing))})"
        )
    else:
        unverified.append(
            f"L{lineno}: {desc[:80]}\n"
            f"      cites {', '.join(commits)}; "
            f"not changed by any cited commit: {', '.join(sorted(missing))}"
        )

print(f"FIX entries checked: {checked}")
print(f"DECIDED entries: {decided}")
print(f"unchecked entries: {unchecked}")

if checked == 0:
    failures.append(
        "no '- [x] FIX:' entry matched the attribution pattern, so this "
        "gate verified nothing (a reworded ledger must not read as a pass)"
    )

# Preservation check: every original entry must still be present by identity
# (severity/class/description + cited files), even when its checkbox or
# disposition was amended. This is what makes "append-only" checkable rather
# than aspirational: a deleted entry fails here.
BASE = sys.argv[2] if len(sys.argv) > 2 else "d70943c7"

# The only sanctioned deviations from verbatim identity, each authorized by the
# recorded 2026-09-25 "Retire TUI now" answer. Both keep the same defect, the
# same cited path:line values, and the same implementing commit as the original;
# only tense and a historical qualifier changed.
AMENDMENT_EXCEPTIONS = (
    "fullscreen TUI discards mouse-wheel events",
    "TUI letter navigation prevents typing prompts",
)


def identity(line: str) -> str:
    body = line.split("FIX: ", 1)[-1].split("DECIDED: ", 1)[-1]
    return re.split(r"\s+—\s+", body)[0].strip()


base = subprocess.run(
    ["git", "show", f"{BASE}:{ledger}"], capture_output=True, text=True
)
preservation_ran = base.returncode == 0
if not preservation_ran:
    print(f"SKIPPED: base ledger {BASE} unreadable; no PASS is claimed")
    failures.append(
        f"base ledger {BASE} is unreadable, so the append-only preservation "
        "check did not run"
    )
else:
    present = {identity(x) for x in ledger_lines if x.startswith("- [")}
    original = [x for x in base.stdout.splitlines() if x.startswith("- [")]
    lost: list[str] = []
    excused = 0
    for entry in original:
        if identity(entry) in present:
            continue
        if any(marker in entry for marker in AMENDMENT_EXCEPTIONS):
            excused += 1
            continue
        lost.append(entry)
    print(
        f"original entries preserved: "
        f"{len(original) - len(lost) - excused}/{len(original)} verbatim, "
        f"{excused} authorized amendment(s)"
    )
    if lost:
        print(f"REMOVED ORIGINAL ENTRIES: {len(lost)}")
        for row in lost:
            print(f"  {row[:120]}")
        failures.append(f"{len(lost)} original ledger entr(ies) were removed")

if context_only:
    print(f"entries citing unchanged annotated context: {len(context_only)}")
    for row in context_only:
        print(f"  {row}")
if unverified:
    print(f"UNVERIFIED FIX entries: {len(unverified)}")
    for row in unverified:
        print(f"  {row}")
    failures.append(f"{len(unverified)} FIX entr(ies) cite no commit that changed a cited file")

# One verdict for every check: a run that skipped the preservation check and
# still had an unverified entry must report both, not exit on the first.
if failures:
    print("FAIL: ledger attribution gate did not hold:")
    for row in failures:
        print(f"  {row}")
    sys.exit(1)
print("PASS: every checked FIX entry cites a commit that changed a cited file")
if preservation_ran:
    print("PASS: no original ledger entry was removed")
print(f"PASS: {checked} FIX entries verified, {decided} DECIDED, {unchecked} unchecked")
PY
