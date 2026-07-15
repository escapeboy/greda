//! Ground-truth datasets: the labelled call-site set (S4) and the
//! natural-language query set (S5), plus their JSONL parsers.
//!
//! Both files are committed to the repo (`bench/php-callsites.jsonl`,
//! `bench/queries.jsonl`) so anyone can re-run the gate. Lines beginning with
//! `#` are comments (used for the provenance header); blank lines are skipped.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The seven call-site strata of benchmark-corpus.md §1, with their target `n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stratum {
    /// Direct static call `Foo::bar()`. Target n = 30.
    DirectStatic,
    /// Instance method on a typed property. Target n = 40.
    InstanceTypedProperty,
    /// Laravel facade (`Cache::get()`) → `__callStatic` → real class. n = 30.
    Facade,
    /// Service-container resolution `app(Foo::class)->bar()`. n = 25.
    Container,
    /// Trait method + late static binding. n = 25.
    TraitLsb,
    /// Eloquent magic (scopes, relations). n = 25.
    Eloquent,
    /// Interface dispatch → single implementation. n = 25.
    InterfaceDispatch,
}

impl Stratum {
    /// Every stratum, in the order benchmark-corpus.md §1 lists them.
    pub const ALL: [Stratum; 7] = [
        Stratum::DirectStatic,
        Stratum::InstanceTypedProperty,
        Stratum::Facade,
        Stratum::Container,
        Stratum::TraitLsb,
        Stratum::Eloquent,
        Stratum::InterfaceDispatch,
    ];

    /// The target count per stratum from benchmark-corpus.md §1. These sum to
    /// the headline **200** hand-labelled sites.
    pub fn target(self) -> u32 {
        match self {
            Stratum::DirectStatic => 30,
            Stratum::InstanceTypedProperty => 40,
            Stratum::Facade => 30,
            Stratum::Container => 25,
            Stratum::TraitLsb => 25,
            Stratum::Eloquent => 25,
            Stratum::InterfaceDispatch => 25,
        }
    }

    /// Canonical string used in the JSONL `stratum` field.
    pub fn as_str(self) -> &'static str {
        match self {
            Stratum::DirectStatic => "direct_static",
            Stratum::InstanceTypedProperty => "instance_typed_property",
            Stratum::Facade => "facade",
            Stratum::Container => "container",
            Stratum::TraitLsb => "trait_lsb",
            Stratum::Eloquent => "eloquent",
            Stratum::InterfaceDispatch => "interface_dispatch",
        }
    }
}

/// The full target count of the labelled set: 200 (benchmark-corpus.md §1).
pub const CALLSITE_TARGET_TOTAL: u32 = 200;

/// The target count of the nDCG query set: 200 (benchmark-corpus.md §2).
pub const QUERY_TARGET_TOTAL: u32 = 200;

/// One hand-labelled call site. The label is derived from the INDEPENDENT
/// runtime oracle (`bench/oracle/php-collapsed-calls.jsonl`): a call the trace
/// actually executed at this `(file,line)`. `expected_decl_symbol` is the
/// concrete forwarded target (the headline convention); `immediate_decl_symbol`
/// is the dispatch frame an LSP lands on (the secondary convention) — equal to
/// the concrete target for a direct, non-dispatch site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSite {
    /// Repo-relative path of the file containing the call.
    pub file: String,
    /// 1-based line of the call site.
    pub line: u32,
    /// 1-based column of the call site.
    pub col: u32,
    /// The called symbol as written at the site, e.g. `Cache::get`.
    pub symbol: String,
    /// Repo-relative path of the file the call resolves into.
    pub expected_decl_file: String,
    /// CONCRETE forwarded declaration the call resolves to (headline label).
    pub expected_decl_symbol: String,
    /// The dispatch frame an LSP would land on (secondary label). Absent for
    /// direct sites, where it is taken to equal `expected_decl_symbol`.
    #[serde(default)]
    pub immediate_decl_symbol: Option<String>,
    /// Polymorphic ruling (build-plan 2026-07-15): when a call dispatches through
    /// an interface/abstract/inherited-trait method, the DECLARED type's method is
    /// ALSO a correct answer, not a miss. These declared-type FQNs (derived from
    /// source, independent of any LSP) score as hits alongside `expected_decl_symbol`.
    #[serde(default)]
    pub accept_also: Vec<String>,
    /// True iff this site has ≥1 `accept_also` — a known two-valid-answers case.
    #[serde(default)]
    pub polymorphic: bool,
    /// Which of the seven strata this site exercises.
    pub stratum: Stratum,
    /// Which corpus the site is drawn from (`laravel/framework` or `firefly-iii`).
    pub corpus: String,
}

/// One natural-language retrieval query with its labelled relevant symbols.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    /// Stable id for cross-referencing results.
    pub id: String,
    /// The query as an agent would phrase it (benchmark-corpus.md §2).
    pub query: String,
    /// 1–5 qualified names that are relevant answers.
    pub relevant: Vec<String>,
    /// Corpus the relevant symbols live in.
    pub corpus: String,
}

/// Parse a JSONL file of `T`, ignoring blank lines and `#` comment lines.
/// Returns a hard error identifying the first malformed line — the referee's
/// own datasets must never silently drop a mangled label.
pub fn parse_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> anyhow::Result<Vec<T>> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
    parse_jsonl_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

/// Parse JSONL from an in-memory string — the unit-testable core of
/// [`parse_jsonl`].
pub fn parse_jsonl_str<T: for<'de> Deserialize<'de>>(text: &str) -> anyhow::Result<Vec<T>> {
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let item: T =
            serde_json::from_str(line).map_err(|e| anyhow::anyhow!("line {}: {e}", i + 1))?;
        out.push(item);
    }
    Ok(out)
}

/// Count call sites per stratum.
pub fn stratum_counts(sites: &[CallSite]) -> BTreeMap<Stratum, u32> {
    let mut counts: BTreeMap<Stratum, u32> = Stratum::ALL.iter().map(|s| (*s, 0)).collect();
    for s in sites {
        *counts.entry(s.stratum).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stratum_targets_sum_to_headline_200() {
        let total: u32 = Stratum::ALL.iter().map(|s| s.target()).sum();
        assert_eq!(total, CALLSITE_TARGET_TOTAL);
    }

    #[test]
    fn parses_callsites_skipping_comments_and_blanks() {
        let text = "\
# provenance header — ignored\n\
\n\
{\"file\":\"src/Cache.php\",\"line\":10,\"col\":5,\"symbol\":\"Cache::get\",\"expected_decl_file\":\"src/Store.php\",\"expected_decl_symbol\":\"Store::get\",\"stratum\":\"facade\",\"corpus\":\"laravel/framework\"}\n";
        let sites: Vec<CallSite> = parse_jsonl_str(text).unwrap();
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].stratum, Stratum::Facade);
        assert_eq!(sites[0].line, 10);
    }

    #[test]
    fn parses_queries() {
        let text = "{\"id\":\"q1\",\"query\":\"where is the order total recalculated\",\"relevant\":[\"App\\\\OrderService::recalculate\"],\"corpus\":\"firefly-iii\"}";
        let qs: Vec<Query> = parse_jsonl_str(text).unwrap();
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].relevant.len(), 1);
    }

    #[test]
    fn malformed_line_is_a_hard_error_with_line_number() {
        let good = "{\"id\":\"q1\",\"query\":\"x\",\"relevant\":[\"A::x\"],\"corpus\":\"c\"}";
        let text = format!("{good}\nnot json at all");
        let err = parse_jsonl_str::<Query>(&text).unwrap_err().to_string();
        assert!(err.contains("line 2"), "error was: {err}");
    }

    #[test]
    fn stratum_counts_cover_all_strata() {
        let counts = stratum_counts(&[]);
        assert_eq!(counts.len(), Stratum::ALL.len());
        assert!(counts.values().all(|&v| v == 0));
    }
}
