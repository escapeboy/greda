#!/usr/bin/env python3
"""Mine INTENT-sourced nDCG candidates from GitHub (issue/PR → diff → symbols).

The S5 nDCG ground truth must originate from user INTENT, never from Greda's graph
(tautology) and never by working backward from a symbol's name (lexical-easiness
trap). This mines merged bug-fix PRs: the query is the PROBLEM-LANGUAGE text (the
linked issue's title/body, or the PR's), and the relevant symbols are the ones the
fixing diff CHANGED — an independent link from version control. Candidates are then
REFEREE-AUDITED (this tool only proposes); every kept pair is verified to exist in
the pinned corpus checkout so Greda can actually find it.

Usage: mine_ndcg.py <owner/repo> <corpus_dir> <max_prs> <bug_label> > candidates.jsonl
  e.g. mine_ndcg.py symfony/symfony <dir> 40 Bug
"""
import json
import re
import subprocess
import sys


def gh(path, *args):
    out = subprocess.run(
        ["gh", "api", path, *args], capture_output=True, text=True
    )
    if out.returncode != 0:
        return None
    try:
        return json.loads(out.stdout)
    except json.JSONDecodeError:
        return None


# Titles that are NOT problem-language intent (noise to skip).
SKIP_TITLE = re.compile(
    r"\b(bump|typo|ci|cs-fixer|phpstan|lint|style|docs?|readme|translation|"
    r"l10n|i18n|changelog|dependenc|composer|npm|yarn|upgrade|deprecat|"
    r"test|refactor|rename|comment|whitespace|formatting)\b",
    re.I,
)
# PHP symbol definitions changed in a patch.
SYM = re.compile(r"^[+\- ].*?\bfunction\s+(\w+)\s*\(", re.M)
CLASS = re.compile(r"^[+\- ].*?\b(?:class|trait|interface)\s+(\w+)", re.M)
# "Fixes #123" / "Closes #123" linking a PR to its issue.
LINKED = re.compile(r"\b(?:fix(?:es|ed)?|close[sd]?|resolve[sd]?)\s+#(\d+)", re.I)


def symbols_in_checkout(corpus_dir, names):
    """Keep only symbols whose `function NAME(` exists in the pinned checkout."""
    present = []
    for n in names:
        r = subprocess.run(
            ["grep", "-rlq", "--include=*.php", f"function {n}(", corpus_dir],
            capture_output=True,
        )
        if r.returncode == 0:
            present.append(n)
    return present


BOT = re.compile(r"(\[bot\]|dependabot|github-actions|renovate)", re.I)


def main() -> int:
    repo, corpus_dir, max_prs, label = (
        sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4],
    )
    # Merged, bug-labelled PRs via search — human bug fixes, not bot/CI noise.
    # Page through several pages of results (each PR is one item).
    items = []
    for page in range(1, 6):
        q = f"repo:{repo}+is:pr+is:merged+label:{label}"
        res = gh(
            f"/search/issues?q={q}&sort=created&order=desc&per_page=50&page={page}"
        )
        batch = (res or {}).get("items", [])
        if not batch:
            break
        items.extend(batch)
    emitted = 0
    for pr in items:
        if emitted >= max_prs:
            break
        title = pr.get("title", "")
        if SKIP_TITLE.search(title) or len(title) < 15:
            continue
        if BOT.search(pr.get("user", {}).get("login", "")):
            continue
        num = pr["number"]
        # Pull the fixing diff's changed symbols.
        files = gh(f"/repos/{repo}/pulls/{num}/files?per_page=100") or []
        if not (1 <= len(files) <= 4):  # small, precise diffs only
            continue
        names = set()
        for f in files:
            # Ground truth is the PRODUCTION symbol fixed, never the test that
            # exercises it — skip test files entirely.
            if re.search(r"/Tests?/|Test\.php$", f.get("filename", "")):
                continue
            patch = f.get("patch", "") or ""
            names.update(SYM.findall(patch))
            names.update(CLASS.findall(patch))
        # Drop test methods (test*), magic methods (__*), and trivially short names —
        # generic/ambiguous ground truth that any class has.
        names = {
            n
            for n in names
            if len(n) > 3 and not n.startswith(("test", "__", "provide", "data"))
        }
        if not (1 <= len(names) <= 6):
            continue
        present = symbols_in_checkout(corpus_dir, names)
        if not present:
            continue
        # Prefer the linked ISSUE's text (richer problem-language) over the PR body.
        body = pr.get("body", "") or ""

        def clean(t):
            # Strip issue-template boilerplate and markdown headers.
            t = re.split(r"###|\bSymfony version|\| Q\b|<!--", t)[0]
            return re.sub(r"\s+", " ", t).strip().strip(".").strip()

        query_text = clean(title)
        m = LINKED.search(body)
        if m:
            issue = gh(f"/repos/{repo}/issues/{m.group(1)}")
            if issue and issue.get("title"):
                itext = clean(issue["title"])
                ibody = clean((issue.get("body") or "").split("\n\n")[0])[:250]
                query_text = f"{itext}. {ibody}".strip(". ").strip()
        cand = {
            "query": query_text,
            "relevant_symbols": sorted(present),
            "source": f"https://github.com/{repo}/pull/{num}",
            "repo": repo,
            "n_changed_symbols": len(names),
            "difficulty": None,  # referee assigns: lexical | semantic
            "audited": False,
        }
        print(json.dumps(cand))
        emitted += 1
    print(f"# emitted {emitted} candidates from {repo}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
