# nDCG referee audit — mined candidates → curated set (2026-07-15)

**Referee = me. This audit uses ONLY the mined query text + the PR-diff symbol list
(both sourced from version control, independent of Greda). It never consults Greda's
graph or retrieval — it cannot work backward from the answer.** Tool:
`tools/audit_ndcg.py` (+ `manual-picks.json` for the judgment calls). Fully
reproducible: re-running the tool reproduces the auto decisions bit-for-bit.

## Rules applied

1. **Diffuse drop** — >3 candidate production symbols ⇒ no single identifiable
   symptom target ⇒ drop (multi-symbol discipline).
2. **Contentless drop** — after stripping bug-category words (fix/bug/error/null/…),
   <2 content tokens remain ⇒ no retrievable intent (e.g. "Fix nullpointer", "Fix
   type error", "fixed issue in the filename") ⇒ drop. Applies uniformly to lexical
   and semantic; a query with no content can't measure retrieval.
3. **Symptom pick** (for 2–3 symbols) — the ONE symbol the query points at:
   - exactly one symbol lexically matches the query → auto-pick it;
   - zero or >1 match → **referee hand-picks** (`manual-picks.json`) or drops with a
     published reason.
   1-symbol candidates: that symbol is the target.
4. **Difficulty** — `lexical` if the query names the symbol **or its containing
   class/file** (either is BM25-findable); else `semantic`. Checking the class/file
   name too **purifies the semantic stratum** — a dev-PR title like "Update
   InstanceService, fix total post count" is lexical (names the class), not semantic.
   Computed on the picked symptom only; erring toward `lexical` keeps the semantic
   headline genuinely hard rather than flattering retrieval.

## Result — 221 raw → 185 kept, 36 dropped

| corpus_type | lexical | semantic | total |
|---|---|---|---|
| **laravel-app** | 82 | **23** | 105 |
| framework (symfony) | 43 | 37 | 80 |
| **total** | 125 | 60 | **185** |

Drops (36, all in `drops.jsonl`): 19 diffuse (>3 symbols) + ~6 contentless + 11
referee hand-drops (file-naming dev-titles with no symptom, static-analysis/chore
fixes, compound titles, symbol↔symptom mismatch, diffuse-across-parallel-methods).

## Key finding — the mined app-SEMANTIC stratum is small (23)

Mined bug-fix PR titles skew lexical: they're dev-authored and routinely name the
class/command ("Update ApiV1StoryController…", "Update ActivityHandler.php"). After
honestly labelling those lexical, only **23** mined app queries are pure
problem-language with no lexical handle — the genuine "user describes the symptom,
doesn't know the symbol" case. The 23 are real and clean (e.g. "Lyrics embedded in
FLAC files not working" → `fromGetId3Info`; "artist deleted if album artist is
provided" → `updateSong`; "keep search index in sync with post-scan mass-deletes" →
`prune`; "Fix S3 key derivation" → `storageMetadata`).

This is why the referee-authored **~80 Laravel-pattern semantic queries** (next step)
are the headline app-semantic backbone — authored against these same app corpora,
spanning Eloquent scopes/relations, facades, queued jobs, events/listeners, form
requests, policies. Combined app-semantic ≈ 23 mined + ~80 authored ≈ ~100.
Reported by-corpus-type always; the S5 headline is the LARAVEL-APP semantic stratum.
