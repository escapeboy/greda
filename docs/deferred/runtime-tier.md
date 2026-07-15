# Deferred — runtime-`provenance`-tier resolution (ADR-0009 tier 2)

**Status:** DEFERRED to after M1. Scoped to exactly two known cases. Not a blocker.
S4 is green at 97.8% concrete-claim precision **without** this tier.

The runtime tier is ADR-0009's second tier: capture accessor→concrete from an actual
trace (independent of the scoring oracle) for the DI cases a static parse cannot
follow, tagged `provenance: runtime`. Building it now is out of order — it depends on
the end-to-end index/emit pipeline that **M1** delivers, and it is 2 sites, not a
gate risk.

## The exact cases (the 2 genuine wrong left in the S4 set)

1. **Mail manager → delegate.** `Mail::…` resolves via the facade/container map to
   `Illuminate\Mail\MailManager`, but the runtime dispatch delegates to
   `Illuminate\Mail\Mailer`. A static binding parse stops at the manager; only a
   trace sees the delegation. `via: facade`, but the concrete is one hop past the
   bound class.
2. **`$this->connection->…` → runtime subclass.** Intelephense resolves the property
   to the base `Illuminate\Database\Connection`; the runtime object is a concrete
   subclass (`SQLiteConnection`, `MySqlConnection`, …). Statically unresolvable — a
   base has many subclasses; only a trace fixes which one ran. **Correctly NOT
   credited by the polymorphic ruling** (a concrete superclass is excluded), so it
   stays a genuine miss until the runtime tier lands.

## Why deferred, not dropped

- Both are honest fallbacks today (facade-class / base-class edge, `via` tag), never
  guessed concretes — the fail-safe holds.
- The runtime tier reuses the S4 oracle's own trace-capture machinery
  (`bench/oracle/tools/collapse_trace.py`), which becomes reusable infrastructure
  once M1's `greda index --mode full` pipeline exists.
- Bounded scope: this note is the whole backlog for the tier — these 2 patterns
  (manager-delegation, base→runtime-subclass), nothing open-ended.

## Trigger to pick this up

After M1 is green and `greda index --mode full` emits `bench/results/*.json`. Then:
capture the two delegation/subclass hops from a warm trace, tag `provenance: runtime`,
re-score. Target: 91/91 → move both from "genuine wrong" to covered-at-runtime-tier.
Do **not** weaken the 97% gate to absorb them; they are already excluded honestly.
