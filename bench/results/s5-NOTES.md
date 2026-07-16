# S5 results — how to read `s5-greda.json`

**The nDCG@10 numbers are a conservative FLOOR, not a quality ceiling.** They
systematically UNDER-measure real retrieval quality for two reasons:

1. **Single-symbol oracle labels.** Each query is labelled with exactly ONE relevant
   symbol. Retrieval frequently returns an equally-valid *sibling* (e.g. "S3 key
   derivation" → `Song::getPathFromS3BucketAndKey`, arguably better than the labelled
   `storageMetadata`) and scores 0 for it. A correct-but-different answer is penalised.
2. **Test + frontend pollution.** The index includes test files and TS/JS frontend, which
   crowd top-k for a PHP-app-code target. Identical for all modes/systems (so comparisons
   stay fair), but it drags absolute scores down.

Same under-measurement class as S4 (declared-vs-runtime, where intelephense's own ceiling
bounded the number, not Greda). Treat these as lower bounds.

**The upstream comparison is a CAPABILITY difference, not a scoreboard.** Upstream
(codebase-memory-mcp 0.9.0) has no semantic/vector tier at all — only lexical search. So
"Greda 0.126 vs upstream 0.000" on the semantic stratum means "Greda HAS a semantic tier;
upstream does not," not "Greda is better at semantic search." State it that way everywhere.
