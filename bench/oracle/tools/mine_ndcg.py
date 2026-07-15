#!/usr/bin/env python3
"""Mine INTENT-sourced nDCG candidates from GitHub (issue/PR → diff → symbols).

The S5 nDCG ground truth must originate from user INTENT, never from Greda's graph
(tautology) and never by working backward from a symbol's name (lexical-easiness
trap). This mines merged bug-fix PRs: the query is the PROBLEM-LANGUAGE text (the
linked issue's title/body, or the PR's), and the relevant symbols are the ones the
fixing diff CHANGED — an independent link from version control. Candidates are then
REFEREE-AUDITED (this tool only proposes); every kept pair is verified to exist in
the pinned corpus checkout so Greda can actually find it.

Usage: mine_ndcg.py <owner/repo> <prefix_checkout_dir> <max> <bug_label> <since> > out.jsonl
  e.g. mine_ndcg.py symfony/symfony <s5-checkout> 40 Bug 2025-11-15

TEMPORAL HONESTY (guardrail 1): `prefix_checkout_dir` MUST be a checkout that
PREDATES the fixes (the "issue open" state), and `since` MUST be that checkout's
date — only PRs merged AFTER it are mined, so the ground-truth symbol is verified
in its PRE-fix form, not the hindsight-named version. MULTI-SYMBOL (guardrail 2):
a PR touching >1 production symbol is flagged `needs_referee_pick`; the referee
labels ONLY the symptom's symbol during audit; >6 symbols is dropped as too diffuse.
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
# PHP symbol definitions changed in a patch (the signature line itself is +/-/context).
SYM = re.compile(r"^[+\- ].*?\bfunction\s+(\w+)\s*\(", re.M)
CLASS = re.compile(r"^[+\- ].*?\b(?:class|trait|interface)\s+(\w+)", re.M)
# The ENCLOSING symbol of a change — git puts the containing function/class after the
# `@@ -a,b +c,d @@` marker (function-context). A bug fix usually edits a method BODY,
# so the method name appears ONLY here, never on a changed line. This is the symptom's
# symbol and the primary ground-truth source; without it yield collapses to fixes that
# happen to touch a signature line. e.g. `@@ -27,7 +27,10 @@ public function handle()`.
HUNK_CTX = re.compile(
    r"^@@ .*? @@\s*.*?\b(?:function\s+(\w+)\s*\(|"
    r"(?:class|trait|interface)\s+(\w+))",
    re.M,
)
# "Fixes #123" / "Closes #123" linking a PR to its issue.
LINKED = re.compile(r"\b(?:fix(?:es|ed)?|close[sd]?|resolve[sd]?)\s+#(\d+)", re.I)


def build_symbol_set(corpus_dir):
    """One pass: every `function NAME(` defined in the pre-fix checkout."""
    out = subprocess.run(
        ["grep", "-rhoE", r"function [a-zA-Z_][a-zA-Z0-9_]*\(",
         "--include=*.php", corpus_dir],
        capture_output=True, text=True,
    )
    return {
        line[len("function "):-1]
        for line in out.stdout.splitlines()
        if line.startswith("function ")
    }


def symbols_in_checkout(symset, names):
    """Keep only symbols defined in the pre-fix checkout (in-memory lookup)."""
    return [n for n in names if n in symset]


# Non-app Laravel paths: no queryable app symbols live here, so a fix touching them
# is not a semantic-retrieval target. (Blade *.blade.php also caught by `.php` +
# /views/, but list it explicitly.)
NON_APP = re.compile(
    r"/(migrations|seeders|seeds|factories|config|routes|lang|views|"
    r"public|bootstrap|storage|node_modules|vendor)/|\.blade\.php$",
    re.I,
)
BOT = re.compile(r"(\[bot\]|dependabot|github-actions|renovate)", re.I)
# Positive bug-language for repos WITHOUT a bug label (e.g. firefly): the title
# must describe a malfunction, not a feature/chore.
POS_TITLE = re.compile(
    r"\b(fix|bug|error|crash|broken|breaks?|fail(s|ed|ing)?|wrong|incorrect|"
    r"invalid|regression|unexpected|does ?n'?t|not work|cannot|can'?t|missing|"
    r"exception|null|undefined|throws?)\b",
    re.I,
)


def main() -> int:
    repo, corpus_dir, max_prs, label, since = (
        sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], sys.argv[5],
    )
    # Merged, bug-labelled PRs via search — human bug fixes, not bot/CI noise.
    # Page through several pages of results (each PR is one item).
    # `label` of "-" means the repo has no bug label (e.g. firefly): mine all merged
    # PRs and require a positive bug-language title instead.
    labelless = label == "-"
    items = []
    for page in range(1, 11):
        # `merged:>since` enforces temporal honesty — only fixes AFTER the pre-fix
        # checkout, so the ground-truth symbol is in its pre-fix form.
        lbl = "" if labelless else f"+label:{label}"
        q = f"repo:{repo}+is:pr+is:merged{lbl}+merged:>{since}"
        res = gh(
            f"/search/issues?q={q}&sort=created&order=asc&per_page=50&page={page}"
        )
        batch = (res or {}).get("items", [])
        if not batch:
            break
        items.extend(batch)
    symset = build_symbol_set(corpus_dir)
    print(f"# {repo}: {len(items)} bug PRs after {since}, {len(symset)} symbols in checkout",
          file=sys.stderr)
    emitted = 0
    for i, pr in enumerate(items):
        if emitted >= max_prs:
            break
        if i % 25 == 0:
            print(f"#   examined {i}/{len(items)} PRs, emitted {emitted}",
                  file=sys.stderr, flush=True)
        title = pr.get("title", "")
        if SKIP_TITLE.search(title) or len(title) < 15:
            continue
        if BOT.search(pr.get("user", {}).get("login", "")):
            continue
        # Label-less repos: the title itself must describe a malfunction.
        if labelless and not POS_TITLE.search(title):
            continue
        num = pr["number"]
        # Pull the fixing diff's changed symbols.
        files = gh(f"/repos/{repo}/pulls/{num}/files?per_page=100") or []
        if not (1 <= len(files) <= 6):  # small, precise diffs only
            continue
        # symbol name -> set of production files it was fixed in (qualification: a bare
        # method like `handle` is ambiguous across Jobs; the file disambiguates it for
        # the retrieval harness, which scores QUALIFIED symbols).
        sym_files = {}

        def add(name, fn):
            sym_files.setdefault(name, set()).add(fn)

        for f in files:
            fn = f.get("filename", "")
            # Ground truth is the PRODUCTION APP symbol fixed. Skip: tests; the
            # non-app Laravel dirs (migrations/seeders/factories/config/routes/
            # lang/views/bootstrap/public) which hold no queryable app symbols; and
            # anything that isn't PHP (Vue/JS/TS frontend that pixelfed/koel carry).
            if re.search(r"/Tests?/|Test\.php$", fn):
                continue
            if not fn.endswith(".php") or NON_APP.search(fn):
                continue
            patch = f.get("patch", "") or ""
            for n in SYM.findall(patch):
                add(n, fn)
            for n in CLASS.findall(patch):
                add(n, fn)
            # Enclosing function/class from every hunk header — the method whose body
            # was fixed (usually the real symptom target).
            for fn_name, cls_name in HUNK_CTX.findall(patch):
                if fn_name:
                    add(fn_name, fn)
                if cls_name:
                    add(cls_name, fn)
        # Drop test methods (test*), magic methods (__*), and trivially short names —
        # generic/ambiguous ground truth that any class has.
        sym_files = {
            n: fs
            for n, fs in sym_files.items()
            if len(n) > 3 and not n.startswith(("test", "__", "provide", "data"))
        }
        names = set(sym_files)
        # >6 production symbols → too diffuse to have a precise symptom target; drop.
        if not (1 <= len(names) <= 6):
            continue
        present = symbols_in_checkout(symset, names)
        if not present:
            continue
        # Guardrail 2: only symbols present in the PRE-FIX checkout are candidates;
        # when >1, the referee must pick the ONE the symptom points at (do not label
        # all — that inflates recall on incidentally-touched code).
        needs_referee_pick = len(present) > 1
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
            "candidate_symbols": sorted(present),  # referee narrows to the symptom's
            # file(s) each candidate symbol was fixed in — qualifies ambiguous names
            # (handle/render/boot) for harness scoring.
            "symbol_files": {n: sorted(sym_files[n]) for n in sorted(present)},
            "relevant_symbols": sorted(present) if not needs_referee_pick else [],
            "needs_referee_pick": needs_referee_pick,
            "source": f"https://github.com/{repo}/pull/{num}",
            "merged_at": pr.get("pull_request", {}).get("merged_at")
            or pr.get("closed_at"),
            "repo": repo,
            "prefix_pin_since": since,
            "difficulty": None,  # referee assigns: lexical | semantic
            "audited": False,
        }
        print(json.dumps(cand), flush=True)
        emitted += 1
    print(f"# emitted {emitted} candidates from {repo}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
