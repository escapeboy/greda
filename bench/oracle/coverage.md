# Runtime-oracle coverage probe (S4)

phpactor/scip-php would be a SECOND blind analyser (same static
blindness as intelephense) — averaging two blind analysers is not
sight. So the control is a *coverage* probe, not a truth oracle: a
syntactic census of static-visible call sites, intersected with the
(file,line) sites the runtime trace actually executed. It answers one
question — how much app code did the executed corpus reach? — and is
NEVER used to overrule a runtime label or averaged into precision.

A syntactic census over-counts (flags dynamic sites too), so coverage
here is a conservative LOWER bound.

| corpus | app roots | static call sites | runtime-covered | coverage |
|---|---|---:|---:|---:|
| firefly-iii | app | 22204 | 151 | 0.7% |
| laravel-framework | src | 21373 | 4548 | 21.3% |

**Reading it:** low coverage means the test suites that generated
the oracle exercised a minority of app code — the labelled set is
drawn only from executed paths (sampling bias, disclosed). It does
NOT mean the labels are wrong; every label is a real executed edge.
