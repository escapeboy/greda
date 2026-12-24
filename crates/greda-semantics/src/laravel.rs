//! Framework-aware post-LSP rewrite for Laravel (ADR-0009).
//!
//! Intelephense resolves a facade call to the **facade class** (`Log::warning` →
//! `Illuminate\Support\Facades\Log::warning`) and an interface-typed call to the
//! **interface** — never to the runtime concrete, which lives behind the service
//! container. This module parses the app's declared DI wiring and rewrites such an
//! edge to its concrete target, tagged with the [`Via`] that produced it. It is
//! **fail-safe**: an ambiguous or absent mapping yields `None`, and the caller
//! keeps the honest facade-class/interface edge — never a guessed concrete.
//!
//! Three static maps, all parsed from source (never hardcoded framework knowledge):
//!   - [`container`](LaravelMaps::container): `bind/singleton(Abstract, Concrete)`
//!     from service providers — the differentiator (runtime DI wiring no static
//!     analyser models).
//!   - [`facade`](LaravelMaps::facade): each `Facade`'s `getFacadeAccessor()` +
//!     `config/app.php` aliases, resolved *through* the container map.
//!   - [`models`](LaravelMaps::models): `class X extends Model` — Eloquent static
//!     magic (`create`/`find`/scopes) maps structurally to `Builder::<m>`.
//!
//! The ~45% of facade sites bound through runtime closures/method-chains
//! (`Schema` = `'db.schema'` → `$app['db']->connection()->getSchemaBuilder()`) or
//! delegating managers (`Mail` → `MailManager` → `Mailer`) are **not** covered by
//! the static maps; ADR-0009 fills those from the `runtime` provenance tier, which
//! is out of this module's scope (and must use a trace independent of the S4
//! oracle). Here they fall through to `None` → honest fallback.

use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Which map produced a rewrite — the audit tag on the emitted concrete edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Facade,
    Container,
    Eloquent,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Via::Facade => "facade",
            Via::Container => "container",
            Via::Eloquent => "eloquent",
        }
    }
}

/// Eloquent static/`__call` magic that forwards to the query builder. A call to
/// any of these on a `Model` subclass resolves to `Builder::<method>`.
const ELOQUENT_BUILDER_MAGIC: &[&str] = &[
    "create",
    "make",
    "find",
    "findOrFail",
    "findMany",
    "first",
    "firstOrFail",
    "firstOrCreate",
    "firstOrNew",
    "updateOrCreate",
    "where",
    "whereIn",
    "count",
    "get",
    "all",
    "query",
    "with",
    "has",
    "whereHas",
    "orderBy",
    "paginate",
    "pluck",
    "value",
    "exists",
    "insert",
    "destroy",
];

const BUILDER: &str = "Illuminate\\Database\\Eloquent\\Builder";

/// The parsed Laravel resolution maps for one project root.
#[derive(Debug, Default)]
pub struct LaravelMaps {
    /// container key / interface FQN → concrete class FQN (unambiguous only).
    container: HashMap<String, String>,
    /// facade class FQN → concrete class FQN (accessor resolved through container).
    facade: HashMap<String, String>,
    /// class-basenames that extend an Eloquent model.
    models: HashSet<String>,
}

impl LaravelMaps {
    /// Parse the maps from a project root. Best-effort and tolerant: files that do
    /// not parse contribute nothing. Only cheap-to-classify files are read
    /// (`*ServiceProvider.php`, `**/Facades/*.php`, `config/app.php`, model files).
    pub fn build(root: &Path) -> Self {
        let mut container: HashMap<String, Vec<String>> = HashMap::new();
        let mut accessors: HashMap<String, String> = HashMap::new(); // facade FQN → accessor
        let mut aliases: HashMap<String, String> = HashMap::new(); // 'Log' → facade FQN
        let mut models: HashSet<String> = HashSet::new();

        for path in greda_core::index::php_files(root, &[".git", "node_modules", "storage"]) {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let path_str = format!("/{}", greda_core::index::rel_path(root, &path));
            let is_provider = name.ends_with("ServiceProvider.php");
            let is_facade = path_str.contains("/Facades/") || name.ends_with("Facade.php");
            let is_config_app = path_str.ends_with("/config/app.php");
            // Models: cheap prefilter by directory; content-verified below.
            let maybe_model = path_str.contains("/Models/") || path_str.contains("/Model/");
            if !(is_provider || is_facade || is_config_app || maybe_model) {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&path) else {
                continue;
            };
            let uses = use_map(&src);
            let ns = namespace(&src);
            if is_provider {
                for (abstract_, concrete) in parse_bindings(&src, &uses, ns.as_deref()) {
                    container.entry(abstract_).or_default().push(concrete);
                }
            }
            if is_facade && let Some((fqn, accessor)) = parse_facade(&src, &uses, ns.as_deref()) {
                accessors.insert(fqn, accessor);
            }
            if is_config_app {
                aliases = parse_aliases(&src, &uses, ns.as_deref());
            }
            if maybe_model
                && extends_model(&src)
                && let Some(cls) = class_name(&src)
            {
                models.insert(cls);
            }
        }

        // Collapse container bindings: keep only the unambiguous ones (a single
        // distinct concrete across all providers). Never guess among rivals.
        let container: HashMap<String, String> = container
            .into_iter()
            .filter_map(|(k, mut v)| {
                v.sort();
                v.dedup();
                (v.len() == 1).then(|| (k, v.into_iter().next().unwrap()))
            })
            .collect();

        // Resolve each facade accessor through the container map (or a `::class`
        // accessor directly) to a concrete class.
        let mut facade: HashMap<String, String> = HashMap::new();
        for (fqn, accessor) in &accessors {
            if let Some(concrete) = resolve_accessor(accessor, &container) {
                facade.insert(fqn.clone(), concrete);
            }
        }
        // config/app.php aliases point the short name at the facade FQN; fold them
        // in so a rewrite keyed on the alias resolves too.
        for (short, facade_fqn) in &aliases {
            if let Some(concrete) = facade.get(facade_fqn) {
                facade.insert(format!("alias:{short}"), concrete.clone());
            }
        }

        LaravelMaps {
            container,
            facade,
            models,
        }
    }

    /// Rewrite an LSP result to its concrete runtime target, or `None` (→ the
    /// caller keeps the honest LSP edge). `symbol` is the call as written
    /// (`Log::warning`, `AccountType::create`, `$this->repo->find`); `lsp_dst` is
    /// intelephense's resolved FQN (`Facades\Log::warning`) or `None`.
    pub fn rewrite(&self, symbol: &str, lsp_dst: Option<&str>) -> Option<(String, Via)> {
        // 1. Facade: the LSP landed on a facade class → route through facade map.
        //    2. Container: the LSP landed on an interface/abstract with a unique binding.
        if let Some(dst) = lsp_dst
            && let Some((class, method)) = split_member(dst)
        {
            if let Some(concrete) = self.facade.get(class) {
                return Some((format!("{concrete}::{method}"), Via::Facade));
            }
            if let Some(concrete) = self.container.get(class) {
                return Some((format!("{concrete}::{method}"), Via::Container));
            }
        }
        // 3. Eloquent magic — ONLY when intelephense returned nothing. A real Model
        //    static (`Model::query`) resolves fine and must NOT be overridden; only
        //    the `__call`/`__callStatic`-forwarded surface (`create`, …) is null and
        //    needs the structural Builder mapping. Overriding a good LSP edge would
        //    turn a correct answer wrong — the exact fail-safe violation to avoid.
        if lsp_dst.is_none()
            && let Some((recv, method)) = split_member(symbol)
        {
            let recv_base = basename(recv);
            if self.models.contains(recv_base) && ELOQUENT_BUILDER_MAGIC.contains(&method) {
                return Some((format!("{BUILDER}::{method}"), Via::Eloquent));
            }
            // Facade via the config alias short-name (when LSP gave nothing).
            if let Some(concrete) = self.facade.get(&format!("alias:{recv_base}")) {
                return Some((format!("{concrete}::{method}"), Via::Facade));
            }
        }
        None
    }

    /// The concrete class behind a facade class.
    pub fn facade(&self, class: &str) -> Option<&str> {
        self.facade.get(class).map(String::as_str)
    }

    /// The concrete class the container makes for an interface.
    pub fn bound(&self, class: &str) -> Option<&str> {
        self.container.get(class).map(String::as_str)
    }

    /// Counts, for diagnostics / the S4 report.
    pub fn stats(&self) -> (usize, usize, usize) {
        (self.container.len(), self.facade.len(), self.models.len())
    }
}

// ---------------------------------------------------------------------------
// Parsers — hand-rolled (no regex dep), tolerant and best-effort.
// ---------------------------------------------------------------------------

/// `Ns\Class::method` / `Ns\Class->method` → (`Ns\Class`, `method`).
fn split_member(qn: &str) -> Option<(&str, &str)> {
    let norm = qn.rsplit_once("::").or_else(|| qn.rsplit_once("->"));
    norm.filter(|(c, m)| !c.is_empty() && !m.is_empty())
}

fn basename(fqn: &str) -> &str {
    fqn.rsplit(['\\', '/']).next().unwrap_or(fqn)
}

/// Map short class name → FQN from a file's `use` statements (+ `use X as Y`).
pub(crate) fn use_map(src: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let mut offset = 0;
    for line in src.split_inclusive('\n') {
        let start = offset + line.len() - line.trim_start().len();
        offset += line.len();
        let Some(rest) = src[start..].strip_prefix("use ") else {
            continue;
        };
        let Some((statement, _)) = rest.split_once(';') else {
            continue;
        };
        let statement = crate::php_types::without_comments(statement);
        let (prefix, names) = match statement.split_once('{') {
            Some((prefix, names)) => (prefix.trim(), names.trim_end().trim_end_matches('}')),
            None => ("", statement.as_str()),
        };
        for name in names.split(',').map(str::trim) {
            let full = format!("{prefix}{name}");
            if name.is_empty() || full.starts_with("function ") || full.starts_with("const ") {
                continue;
            }
            let mut parts = full.split(" as ").map(str::trim);
            let fqn = parts.next().unwrap_or_default().trim_start_matches('\\');
            let alias = parts.next().unwrap_or_else(|| basename(fqn));
            m.insert(alias.to_string(), fqn.to_string());
        }
    }
    m
}

/// Resolve a class token as written (`Foo`, `\A\B\Foo`, `A\B\Foo`) to an FQN using
/// the file's `use` map and namespace. Precedence (PHP name resolution): a
/// leading `\` is absolute; a name already containing `\` is namespace-relative
/// only if not aliased; an unqualified name resolves via `use`, else via the
/// current namespace. Getting the FQN right is load-bearing: a bare `LogManager`
/// would not match the oracle's `Illuminate\Log\LogManager` and the fail-safe
/// would misfire (emit a "wrong" concrete that is really the right class).
fn resolve_class(token: &str, uses: &HashMap<String, String>, ns: Option<&str>) -> String {
    let t = token.trim();
    if let Some(abs) = t.strip_prefix('\\') {
        return abs.to_string();
    }
    if t.contains('\\') {
        // A\B\C — its head may be aliased by a `use`; else it is ns-relative.
        let head = t.split('\\').next().unwrap_or(t);
        if let Some(base) = uses.get(head) {
            let tail = &t[head.len()..];
            return format!("{base}{tail}");
        }
        return match ns {
            Some(n) => format!("{n}\\{t}"),
            None => t.to_string(),
        };
    }
    if let Some(fqn) = uses.get(t) {
        return fqn.clone();
    }
    match ns {
        Some(n) => format!("{n}\\{t}"),
        None => t.to_string(),
    }
}

/// Extract `(abstract, concrete)` bindings from a service provider.
/// Handles `->bind/singleton/scoped/instance/singletonIf('key'|Abstract::class, …)`
/// where the concrete is a `Concrete::class` 2nd arg or the first `new Concrete(` in
/// a closure body. Method-chain/variable closures yield nothing (unresolvable).
fn parse_bindings(
    src: &str,
    uses: &HashMap<String, String>,
    ns: Option<&str>,
) -> Vec<(String, String)> {
    const METHODS: &[&str] = &[
        "singleton",
        "singletonIf",
        "bind",
        "bindIf",
        "scoped",
        "instance",
    ];
    let mut out = Vec::new();
    for m in METHODS {
        let needle = format!("{m}(");
        let mut from = 0;
        while let Some(i) = src[from..].find(&needle) {
            let start = from + i + needle.len();
            from = start;
            // Bound the binding expression: up to the statement terminator.
            let seg_end = src[start..]
                .find(");\n")
                .or_else(|| src[start..].find(");"))
                .map(|e| start + e)
                .unwrap_or_else(|| (start + 600).min(src.len()));
            let seg = &src[start..seg_end];
            let Some(abstract_tok) = first_arg(seg) else {
                continue;
            };
            let abstract_ = normalize_abstract(&abstract_tok, uses, ns);
            if abstract_.is_empty() {
                continue;
            }
            // Concrete: `new X(` anywhere in the body, else a bare `Y::class` 2nd arg.
            let concrete =
                find_new_class(seg, uses, ns).or_else(|| second_class_arg(seg, uses, ns));
            if let Some(c) = concrete {
                out.push((abstract_, c));
            }
        }
    }
    out
}

/// The first argument token of a call body: `'key'`, `"key"`, or `Something::class`.
fn first_arg(seg: &str) -> Option<String> {
    let seg = seg.trim_start();
    if let Some(rest) = seg.strip_prefix('\'') {
        return rest.split('\'').next().map(|s| format!("'{s}'"));
    }
    if let Some(rest) = seg.strip_prefix('"') {
        return rest.split('"').next().map(|s| format!("'{s}'"));
    }
    // Class::class up to the comma.
    let head = seg.split(',').next()?.trim();
    head.strip_suffix("::class").map(|c| c.trim().to_string())
}

/// `'key'` stays a bare key; a class token is resolved to its FQN.
fn normalize_abstract(tok: &str, uses: &HashMap<String, String>, ns: Option<&str>) -> String {
    if let Some(k) = tok.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return k.to_string();
    }
    resolve_class(tok, uses, ns)
}

/// First `new ClassName(` in a body → resolved FQN.
fn find_new_class(seg: &str, uses: &HashMap<String, String>, ns: Option<&str>) -> Option<String> {
    let i = seg.find("new ")?;
    let after = &seg[i + 4..];
    let end = after
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\\'))
        .unwrap_or(after.len());
    let tok = after[..end].trim();
    (!tok.is_empty()).then(|| resolve_class(tok, uses, ns))
}

/// A `Concrete::class` appearing as the second argument (`bind(A::class, B::class)`).
fn second_class_arg(seg: &str, uses: &HashMap<String, String>, ns: Option<&str>) -> Option<String> {
    let comma = seg.find(',')?;
    let rest = seg[comma + 1..].trim_start();
    let tok = rest.split("::class").next()?.trim();
    if tok.is_empty() || tok.contains(['(', ')', '{', '$']) {
        return None;
    }
    Some(resolve_class(tok, uses, ns))
}

/// Facade class FQN + its `getFacadeAccessor()` return (`'key'` bare, or a class FQN).
fn parse_facade(
    src: &str,
    uses: &HashMap<String, String>,
    ns: Option<&str>,
) -> Option<(String, String)> {
    let file_ns = namespace(src)?;
    let cls = class_name(src)?;
    let fqn = format!("{file_ns}\\{cls}");
    let i = src.find("getFacadeAccessor")?;
    let body = &src[i..(i + 200).min(src.len())];
    let ret = body.find("return ")? + "return ".len();
    let expr = body[ret..].split(';').next()?.trim();
    if let Some(k) = expr.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return Some((fqn, k.to_string()));
    }
    if let Some(c) = expr.strip_suffix("::class") {
        return Some((fqn, resolve_class(c, uses, ns)));
    }
    None
}

/// Resolve a facade accessor to a concrete class. An interface/abstract class
/// accessor (`ResponseFactoryContract::class`) must still be routed THROUGH the
/// container map to its bound concrete; a `::class` accessor that has no binding is
/// taken to already be the concrete (`Vite::class`); a string key is a pure
/// container lookup.
fn resolve_accessor(accessor: &str, container: &HashMap<String, String>) -> Option<String> {
    if let Some(concrete) = container.get(accessor) {
        return Some(concrete.clone());
    }
    if accessor.contains('\\') {
        return Some(accessor.to_string());
    }
    None
}

/// Parse the `'aliases' => [ 'Log' => …\Log::class, … ]` block of `config/app.php`.
fn parse_aliases(
    src: &str,
    uses: &HashMap<String, String>,
    ns: Option<&str>,
) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let Some(i) = src.find("'aliases'").or_else(|| src.find("\"aliases\"")) else {
        return m;
    };
    let block = &src[i..(i + 6000).min(src.len())];
    for line in block.lines() {
        let l = line.trim().trim_end_matches(',');
        let Some((k, v)) = l.split_once("=>") else {
            continue;
        };
        let key = k.trim().trim_matches(['\'', '"']);
        let val = v.trim();
        if key.is_empty() || key.contains('[') {
            continue;
        }
        if let Some(c) = val.strip_suffix("::class") {
            m.insert(key.to_string(), resolve_class(c, uses, ns));
        }
    }
    m
}

fn namespace(src: &str) -> Option<String> {
    src.lines().find_map(|l| {
        l.trim()
            .strip_prefix("namespace ")
            .map(|n| n.trim_end_matches(';').trim().to_string())
    })
}

fn class_name(src: &str) -> Option<String> {
    for l in src.lines() {
        let t = l.trim();
        if let Some(rest) = t
            .strip_prefix("class ")
            .or_else(|| t.strip_prefix("final class "))
        {
            return rest.split_whitespace().next().map(|s| s.trim().to_string());
        }
    }
    None
}

fn extends_model(src: &str) -> bool {
    // `extends Model` or a common Eloquent base. Best-effort; the model set is only
    // consulted for a `Model::magic()` call, so a false positive still needs the
    // Eloquent-magic method name to fire.
    src.contains("extends Model")
        || src.contains("extends Authenticatable")
        || src.contains("extends Pivot")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_map_resolves_short_and_aliased() {
        let src = "use Illuminate\\Log\\LogManager;\nuse A\\B\\Thing as T;\n";
        let m = use_map(src);
        assert_eq!(m.get("LogManager").unwrap(), "Illuminate\\Log\\LogManager");
        assert_eq!(m.get("T").unwrap(), "A\\B\\Thing");
        let src = "use A\\{ B, // the b\n  C\\D as E,\n};\nuse function A\\f;\nuse F, G\\H;\n";
        let m = use_map(src);
        let mut found: Vec<_> = m.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        found.sort();
        assert_eq!(
            found,
            [("B", "A\\B"), ("E", "A\\C\\D"), ("F", "F"), ("H", "G\\H")]
        );
    }

    #[test]
    fn parse_binding_new_in_closure_qualifies_via_use() {
        let src = "use Illuminate\\Log\\LogManager;\n\
                   $this->app->singleton('log', function ($app) { return new LogManager($app); });";
        let b = parse_bindings(src, &use_map(src), Some("Illuminate\\Log"));
        assert_eq!(
            b,
            vec![("log".into(), "Illuminate\\Log\\LogManager".into())]
        );
    }

    #[test]
    fn parse_binding_new_qualifies_via_namespace_when_no_use() {
        // `new LogManager` with no `use` → resolved against the file namespace.
        let src = "namespace Illuminate\\Log;\n\
                   $this->app->singleton('log', fn ($app) => new LogManager($app));";
        let b = parse_bindings(src, &use_map(src), Some("Illuminate\\Log"));
        assert_eq!(
            b,
            vec![("log".into(), "Illuminate\\Log\\LogManager".into())]
        );
    }

    #[test]
    fn parse_binding_two_class_args() {
        let src = "use App\\Contracts\\Repo;\nuse App\\EloquentRepo;\n\
                   $this->app->bind(Repo::class, EloquentRepo::class);";
        let b = parse_bindings(src, &use_map(src), Some("App\\Providers"));
        assert_eq!(
            b,
            vec![("App\\Contracts\\Repo".into(), "App\\EloquentRepo".into())]
        );
    }

    #[test]
    fn method_chain_closure_yields_nothing() {
        // The Schema case: no `new`, no 2nd class arg → unresolvable, correctly skipped.
        let src = "$this->app->singleton('db.schema', function ($app) { \
                   return $app['db']->connection()->getSchemaBuilder(); });";
        assert!(parse_bindings(src, &use_map(src), Some("Illuminate\\Database")).is_empty());
    }

    #[test]
    fn facade_string_accessor_resolves_through_container() {
        let facade_src = "namespace Illuminate\\Support\\Facades;\n\
                          class Log extends Facade {\n\
                          protected static function getFacadeAccessor() { return 'log'; } }";
        let (fqn, accessor) = parse_facade(
            facade_src,
            &use_map(facade_src),
            Some("Illuminate\\Support\\Facades"),
        )
        .unwrap();
        assert_eq!(fqn, "Illuminate\\Support\\Facades\\Log");
        assert_eq!(accessor, "log");
        let mut container = HashMap::new();
        container.insert("log".to_string(), "Illuminate\\Log\\LogManager".to_string());
        assert_eq!(
            resolve_accessor(&accessor, &container).as_deref(),
            Some("Illuminate\\Log\\LogManager")
        );
    }

    #[test]
    fn interface_accessor_routes_through_container() {
        // Response's accessor is the CONTRACT; it must resolve to the bound concrete.
        let mut container = HashMap::new();
        container.insert(
            "Illuminate\\Contracts\\Routing\\ResponseFactory".to_string(),
            "Illuminate\\Routing\\ResponseFactory".to_string(),
        );
        assert_eq!(
            resolve_accessor(
                "Illuminate\\Contracts\\Routing\\ResponseFactory",
                &container
            )
            .as_deref(),
            Some("Illuminate\\Routing\\ResponseFactory")
        );
        // A `::class` accessor with no binding (Vite) stays itself.
        assert_eq!(
            resolve_accessor("Illuminate\\Foundation\\Vite", &HashMap::new()).as_deref(),
            Some("Illuminate\\Foundation\\Vite")
        );
    }

    #[test]
    fn rewrite_facade_to_concrete() {
        let mut maps = LaravelMaps::default();
        maps.facade.insert(
            "Illuminate\\Support\\Facades\\Log".into(),
            "Illuminate\\Log\\LogManager".into(),
        );
        let (dst, via) = maps
            .rewrite(
                "Log::warning",
                Some("Illuminate\\Support\\Facades\\Log::warning"),
            )
            .unwrap();
        assert_eq!(dst, "Illuminate\\Log\\LogManager::warning");
        assert_eq!(via, Via::Facade);
    }

    #[test]
    fn rewrite_container_interface_to_concrete() {
        let mut maps = LaravelMaps::default();
        maps.container
            .insert("App\\Contracts\\Repo".into(), "App\\EloquentRepo".into());
        let (dst, via) = maps
            .rewrite("$this->repo->find", Some("App\\Contracts\\Repo::find"))
            .unwrap();
        assert_eq!(dst, "App\\EloquentRepo::find");
        assert_eq!(via, Via::Container);
    }

    #[test]
    fn rewrite_eloquent_magic_structural() {
        let mut maps = LaravelMaps::default();
        maps.models.insert("AccountType".into());
        // intelephense returns null for the magic static → we still map it.
        let (dst, via) = maps.rewrite("AccountType::create", None).unwrap();
        assert_eq!(dst, "Illuminate\\Database\\Eloquent\\Builder::create");
        assert_eq!(via, Via::Eloquent);
    }

    #[test]
    fn rewrite_fails_safe_when_unmapped() {
        let maps = LaravelMaps::default();
        // Unknown facade/interface → None → caller keeps the honest LSP edge.
        assert!(
            maps.rewrite(
                "Schema::create",
                Some("Illuminate\\Support\\Facades\\Schema::create")
            )
            .is_none()
        );
        assert!(maps.rewrite("Foo::bar", None).is_none());
    }
}
