# Oracle changelog — referee-side corrections (auditable)

The instrument must be clean in BOTH directions: under-counting a correct edge is
as dishonest as inflating precision. These are referee-side fixes to the S4
label-builder (`build_callsites.py`) and the ground-truth labels; none touch
greda-core or the engine. Each removes an INSTRUMENT defect, never lowers the bar.

## 2026-07-15 — clean-oracle pass (before this, S4 read 88.9%; after, 97.8%)

**1. Malformed bare-method label (1 site fixed; whole 107-set audited).**
`database/seeders/ExchangeRateSeeder.php:39` `$count = User::count();` was labelled
`count` (bare, no class) — the dispatch-collapse name-identity match had landed on
PHP's GLOBAL `count()` called deeper in the Builder subtree, not `Builder::count`.
Fix: `build_callsites.py` reconstructs a bare eloquent target as
`Illuminate\Database\Eloquent\Builder::<m>`. **Audit:** exactly 1 bare-method label
in the 107-set; no others. Root-cause fix for future runs: `collapse_trace.py`
should require a `::`-method frame for the eloquent collapse (noted, not yet run).

**2. Two-`static::`-per-line anchoring (2 sites fixed).**
`if (static::accessible($a) && static::exists($a, $k))` — two static calls on one
line made `emit-s4`'s `method_col` anchor on the wrong method (`exists` scored for
the `accessible` site). Fix: `build_callsites.py` sets the trait_lsb `symbol` to
`static::<method>` (not the whole line), so anchoring targets this call's token.
(Same class of fix already applied to eloquent symbols on 2026-07-15.)

**3. Polymorphic ruling (14 sites tagged; 5 credited on this run).**
Build-plan ruling (user, 2026-07-15): when a call dispatches through an
interface/abstract/inherited-trait method, the DECLARED type's method is ALSO a
correct answer — it is what an IDE shows and what impact analysis wants; the runtime
concrete is ADDITIONAL information, not the sole truth. Encoded as `accept_also`
(declared-type FQNs) + `polymorphic: true` on each such site, derived FROM SOURCE
(the receiver's `implements`/`extends`/`use` hierarchy + `@method` docblocks),
independent of any LSP — the referee boundary holds. The scorer accepts
`expected_decl_symbol` OR any `accept_also`. Scope guard (as ruled): ONLY the
interface/abstract/trait actually at the call site — NOT any superclass. Examples
credited: `Carbon::now`→`CarbonInterface::now` (×4), `Collection::wrap`→
`EnumeratesValues::wrap` (trait). NOT credited: `connection->getSchemaBuilder`→base
`Connection` (a concrete superclass, excluded by the ruling) — stays a genuine miss.

**Result:** concrete-claim precision 88.9% → **97.8%** (2 genuine wrong left: Mail
manager→delegate, connection→runtime-subclass — both runtime-`provenance`-tier
territory). direct_static/trait_lsb/eloquent all → P100%. No threshold was moved;
only the instrument's own errors were removed from the measurement.
