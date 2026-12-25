//! Laravel route extraction — `greda routes`, S7 UI follow-up.
//!
//! Static-text extraction (no PHP execution): scans `routes/*.php` for
//! `Route::{get,post,put,patch,delete,options,any}(...)` and
//! `Route::resource(...)`/`Route::apiResource(...)` calls, and reports
//! method + path + handler. This is honest, not exhaustive — routes
//! registered dynamically (loops, conditionals, package service providers)
//! are invisible to static text scanning, same honesty stance as the rest of
//! Greda's provenance model (docs/ux-design.md: never invent rows).

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;

/// One extracted route registration.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouteEntry {
    pub method: String,
    pub path: String,
    pub handler: String,
    pub file: String,
    pub line: usize,
    /// Call-chain depth from the handler over `CALLS` (build-plan item 4a).
    /// `0` when the handler is a closure/array-form the extractor can't name,
    /// OR a real leaf handler with no traced callees — see [`route_metadata`].
    /// Left at its default (`0`) unless the caller (`greda routes`) enriches
    /// it from an indexed project db.
    #[serde(default)]
    pub depth: i64,
    /// Best-effort: the handler's call closure reaches a symbol that looks
    /// like a DB access ([`looks_like_db`]). `false` when unenriched.
    #[serde(default)]
    pub touches_db: bool,
    /// Best-effort: the handler is a `TESTS`-edge target, or has a caller
    /// defined under a test directory. `false` when unenriched.
    #[serde(default)]
    pub has_test: bool,
}

const HTTP_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "any"];

const RESOURCE_ACTIONS: &[(&str, &str, &str)] = &[
    // (action, http method, path suffix relative to the resource base)
    ("index", "GET", ""),
    ("create", "GET", "/create"),
    ("store", "POST", ""),
    ("show", "GET", "/{id}"),
    ("edit", "GET", "/{id}/edit"),
    ("update", "PUT", "/{id}"),
    ("destroy", "DELETE", "/{id}"),
];

/// API resources omit the two HTML-form-only actions (`create`, `edit`).
const API_RESOURCE_ACTIONS: &[&str] = &["index", "store", "show", "update", "destroy"];

/// Walk `<repo>/routes/**/*.php` and extract every route registration found.
/// Returns an empty vec (not an error) when the project has no `routes/`
/// directory or no static routes — the caller renders the honest empty state.
pub fn extract(repo: &Path) -> Result<Vec<RouteEntry>> {
    let routes_dir = repo.join("routes");
    let mut out = Vec::new();
    if !fs::symlink_metadata(&routes_dir).is_ok_and(|m| m.is_dir()) {
        return Ok(out);
    }
    let mut files = crate::index::php_files(&routes_dir, &[]);
    files.sort();
    for file in files {
        let rel = crate::index::rel_path(repo, &file);
        let Ok(src) = fs::read_to_string(&file) else {
            continue;
        };
        out.extend(extract_from_source(&src, &rel));
    }
    Ok(out)
}

/// Scan one file's source for `Route::...(` calls, using balanced-paren
/// matching (not a single-line regex) so multi-line calls parse correctly.
pub fn extract_from_source(src: &str, file: &str) -> Vec<RouteEntry> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0usize;
    while let Some(rel) = src[i..].find("Route::") {
        let start = i + rel;
        let after = start + "Route::".len();
        let Some((name, name_end)) = read_ident(src, after) else {
            i = after;
            continue;
        };
        let Some(paren_start) = skip_ws(src, name_end).filter(|&p| bytes[p] == b'(') else {
            i = name_end;
            continue;
        };
        let Some(paren_end) = find_matching_paren(src, paren_start) else {
            i = name_end;
            continue;
        };
        let args_src = &src[paren_start + 1..paren_end];
        let line = 1 + src[..start].matches('\n').count();
        emit_for_call(&name, args_src, file, line, &mut out);
        i = paren_end + 1;
    }
    out
}

fn read_ident(s: &str, from: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut end = from;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    if end == from {
        return None;
    }
    Some((s[from..end].to_string(), end))
}

fn skip_ws(s: &str, from: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = from;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < bytes.len() { Some(i) } else { None }
}

/// `open` indexes a `(`; returns the index of its matching `)`, tracking
/// nested `()[]{}` and skipping content inside string literals (so a `)`
/// or `,` inside a quoted string never confuses the depth count).
fn find_matching_paren(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    let mut in_string: Option<u8> = None;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = in_string {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                in_string = None;
            }
        } else {
            match c {
                b'\'' | b'"' => in_string = Some(c),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Split `args` on top-level commas (respecting `()[]{}` nesting and string
/// literals), trimming whitespace off each piece.
fn split_top_level_args(args: &str) -> Vec<String> {
    let bytes = args.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut in_string: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = in_string {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                in_string = None;
            }
        } else {
            match c {
                b'\'' | b'"' => in_string = Some(c),
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b',' if depth == 0 => {
                    out.push(args[start..i].trim().to_string());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    let tail = args[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'\'' || first == b'"') && first == last {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// Best-effort handler description from a route's second argument. Never
/// fabricates specifics it can't see in the source text.
fn describe_handler(arg: &str) -> String {
    let arg = arg.trim();
    if arg.starts_with('[') {
        // `[FooController::class, 'method']`
        let inner = arg.trim_start_matches('[').trim_end_matches(']');
        let parts = split_top_level_args(inner);
        if parts.len() == 2 {
            let class = parts[0].trim().trim_end_matches("::class").to_string();
            let method = unquote(&parts[1]);
            let short = class.rsplit(['\\', '/']).next().unwrap_or(&class);
            return format!("{short}::{method}");
        }
        return "[array handler]".to_string();
    }
    if arg.starts_with("function") || arg.starts_with("fn(") || arg.starts_with("fn (") {
        return "Closure".to_string();
    }
    if (arg.starts_with('\'') || arg.starts_with('"')) && arg.contains('@') {
        let s = unquote(arg);
        if let Some((class, method)) = s.split_once('@') {
            let short = class.rsplit(['\\', '/']).next().unwrap_or(class);
            return format!("{short}::{method}");
        }
        return s;
    }
    if arg.ends_with("::class") {
        let class = arg.trim_end_matches("::class");
        let short = class.rsplit(['\\', '/']).next().unwrap_or(class);
        return format!("{short}::__invoke");
    }
    if arg.starts_with('\'') || arg.starts_with('"') {
        return unquote(arg);
    }
    arg.to_string()
}

fn emit_for_call(name: &str, args_src: &str, file: &str, line: usize, out: &mut Vec<RouteEntry>) {
    let args = split_top_level_args(args_src);
    let lname = name.to_ascii_lowercase();

    if HTTP_METHODS.contains(&lname.as_str()) && args.len() >= 2 {
        out.push(RouteEntry {
            method: lname.to_ascii_uppercase(),
            path: unquote(&args[0]),
            handler: describe_handler(&args[1]),
            file: file.to_string(),
            line,
            depth: 0,
            touches_db: false,
            has_test: false,
        });
        return;
    }

    if lname == "match" && args.len() >= 3 {
        // Route::match(['get', 'post'], '/path', handler)
        let methods_src = args[0].trim().trim_start_matches('[').trim_end_matches(']');
        let handler = describe_handler(&args[2]);
        let path = unquote(&args[1]);
        for m in split_top_level_args(methods_src) {
            out.push(RouteEntry {
                method: unquote(&m).to_ascii_uppercase(),
                path: path.clone(),
                handler: handler.clone(),
                file: file.to_string(),
                line,
                depth: 0,
                touches_db: false,
                has_test: false,
            });
        }
        return;
    }

    if (lname == "resource" || lname == "apiresource") && args.len() >= 2 {
        let base = unquote(&args[0]);
        let controller = describe_handler(&args[1]);
        let controller_class = controller
            .split("::")
            .next()
            .unwrap_or(&controller)
            .to_string();
        let allowed: Vec<&str> = if lname == "apiresource" {
            API_RESOURCE_ACTIONS.to_vec()
        } else {
            RESOURCE_ACTIONS.iter().map(|(a, _, _)| *a).collect()
        };
        for (action, method, suffix) in RESOURCE_ACTIONS {
            if !allowed.contains(action) {
                continue;
            }
            out.push(RouteEntry {
                method: (*method).to_string(),
                path: format!("/{base}{suffix}"),
                handler: format!("{controller_class}::{action}"),
                file: file.to_string(),
                line,
                depth: 0,
                touches_db: false,
                has_test: false,
            });
        }
    }
}

/// Cap on BFS hops from the handler — keeps `route_metadata` cheap on a hub-
/// heavy graph and matches "call depth", not "everything reachable".
const MAX_ROUTE_DEPTH: i64 = 8;
/// Cap on distinct symbols visited per route — a defence against a syntactic
/// hub (e.g. `make`, matched by bare local name — see `trace.rs`'s edge-keying
/// note) turning one route's BFS into a walk of a large fraction of the graph.
const MAX_ROUTE_VISITED: usize = 300;

/// Local method names commonly used for Eloquent/query-builder DB access. A
/// static-text tier: matching by bare name (not by type), so a completely
/// unrelated `save`/`get`/`create` method also counts, and an unusual data
/// access wrapper (a custom repository method with a different name) is
/// missed. Honest best-effort, not a schema/query analysis — see
/// `docs/ux-design.md`'s "never invent rows" stance and `blast.rs`'s
/// analogous local-name-matching caveat.
const DB_LOCAL_NAMES: &[&str] = &[
    "save",
    "find",
    "findOrFail",
    "where",
    "create",
    "update",
    "delete",
    "query",
    "insert",
    "first",
    "firstOrFail",
    "get",
    "paginate",
    "transaction",
    "all",
    "pluck",
    "count",
    "exists",
];

/// Whether `qname` looks like a DB-access symbol: its qualified name mentions
/// a known DB namespace/facade, or its local (method) name is one of the
/// common Eloquent/query-builder verbs above.
fn looks_like_db(qname: &str) -> bool {
    if qname.contains("Illuminate\\Database") || qname.contains("DB::") {
        return true;
    }
    DB_LOCAL_NAMES.contains(&crate::trace::local_name(qname))
}

/// Whether `file` looks like a test file/directory (case-insensitive path
/// segment `tests`, or a filename ending `Test.php`) — the "test-dir caller"
/// half of the `has_test` heuristic.
pub(crate) fn looks_like_test_path(file: &str) -> bool {
    let lower = file.to_ascii_lowercase();
    lower.split('/').any(|seg| seg == "tests" || seg == "test") || lower.ends_with("test.php")
}

/// Best-effort call-chain metadata for one route handler, computed over the
/// ALREADY-INDEXED project graph (build-plan item 4a): `depth` (BFS hop count
/// from the handler over `CALLS`, capped at [`MAX_ROUTE_DEPTH`]; `0` when the
/// handler is a closure/array-form, or a real leaf with no traced callees —
/// those two cases are indistinguishable here, an honest limitation),
/// `touches_db` (the BFS closure includes a [`looks_like_db`] symbol), and
/// `has_test` (a `TESTS` edge targets the handler, or one of its callers is
/// defined under a test path). This runs over the SYNTACTIC graph, which keys
/// `CALLS`/`TESTS` by bare local name (`trace.rs`'s edge-keying note) — a
/// shared method name can pull in an unrelated symbol's edges. Honest, not
/// exhaustive, matching the rest of this module's stance.
pub fn route_metadata(conn: &Connection, handler: &str) -> Result<(i64, bool, bool)> {
    if handler.is_empty() || handler == "Closure" || handler == "[array handler]" {
        return Ok((0, false, false));
    }

    let mut visited: BTreeSet<String> = BTreeSet::new();
    let resolved = crate::trace::calls_resolved(conn)?;
    visited.insert(crate::trace::local_name(handler).to_string());
    let mut queue: VecDeque<(String, i64)> = VecDeque::new();
    queue.push_back((handler.to_string(), 0));

    let mut depth = 0i64;
    let mut touches_db = looks_like_db(handler);

    while let Some((qname, d)) = queue.pop_front() {
        if d > depth {
            depth = d;
        }
        if d >= MAX_ROUTE_DEPTH || visited.len() >= MAX_ROUTE_VISITED {
            continue;
        }
        let hits = match d {
            0 => crate::trace::callees(conn, &qname)?,
            _ => crate::trace::hop(conn, &qname, crate::trace::Direction::Callees, resolved)?,
        };
        for hit in hits {
            if looks_like_db(&hit.qname) {
                touches_db = true;
            }
            let local = crate::trace::local_name(&hit.qname).to_string();
            if visited.insert(local) {
                queue.push_back((hit.qname, d + 1));
            }
        }
    }

    let has_test = has_test_for(conn, handler)?;

    Ok((depth, touches_db, has_test))
}

/// `has_test` half of [`route_metadata`]: a `TESTS` edge targets `handler`
/// (its local name — same syntactic-graph keying as `CALLS`), or any of its
/// callers is defined under a test path.
fn has_test_for(conn: &Connection, handler: &str) -> Result<bool> {
    let local = crate::trace::local_name(handler);
    let has_tests_edge: bool = conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM edges e
             JOIN nodes dst ON dst.id = e.dst
             WHERE e.edge_type = 'TESTS' AND (dst.qname = ?1 OR dst.qname = ?2)
         )",
        rusqlite::params![handler, local],
        |r| r.get(0),
    )?;
    if has_tests_edge {
        return Ok(true);
    }
    Ok(crate::trace::callers(conn, handler)?
        .iter()
        .any(|h| looks_like_test_path(&h.file)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn symlinks_out_of_the_repository_are_not_followed() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let (outside, repo) = (tmp.path().join("outside"), tmp.path().join("repo"));
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(repo.join("routes")).unwrap();
        fs::write(outside.join("secret.php"), "<?php Route::get('/x', 'A@b');").unwrap();
        symlink(&outside, repo.join("routes/dir")).unwrap();
        symlink(outside.join("secret.php"), repo.join("routes/file.php")).unwrap();
        assert!(extract(&repo).unwrap().is_empty());

        let linked = tmp.path().join("linked");
        fs::create_dir_all(&linked).unwrap();
        symlink(&outside, linked.join("routes")).unwrap();
        assert!(extract(&linked).unwrap().is_empty());
    }

    #[test]
    fn extracts_simple_get() {
        let src = r#"Route::get('/health', [HealthController::class, 'index']);"#;
        let hits = extract_from_source(src, "routes/web.php");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].method, "GET");
        assert_eq!(hits[0].path, "/health");
        assert_eq!(hits[0].handler, "HealthController::index");
    }

    #[test]
    fn extracts_at_syntax_and_multiline() {
        let src = "Route::post(\n  '/users',\n  'UserController@store'\n);";
        let hits = extract_from_source(src, "routes/api.php");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].method, "POST");
        assert_eq!(hits[0].path, "/users");
        assert_eq!(hits[0].handler, "UserController::store");
    }

    #[test]
    fn expands_api_resource() {
        let src = r#"Route::apiResource('posts', PostController::class);"#;
        let hits = extract_from_source(src, "routes/api.php");
        assert_eq!(hits.len(), 5);
        assert!(hits.iter().any(|h| h.method == "GET" && h.path == "/posts"));
        assert!(
            hits.iter()
                .any(|h| h.method == "DELETE" && h.path == "/posts/{id}")
        );
        assert!(!hits.iter().any(|h| h.path == "/posts/create"));
    }

    #[test]
    fn ignores_non_route_calls() {
        let src = "Foo::bar('/nope', 'x');";
        assert!(extract_from_source(src, "routes/web.php").is_empty());
    }

    /// Insert one node and return its id.
    fn insert_node(conn: &Connection, qname: &str, file: &str) -> i64 {
        conn.execute(
            "INSERT INTO nodes(qname, label, file, start_line, end_line) VALUES (?1, 'Method', ?2, 1, 1)",
            rusqlite::params![qname, file],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn insert_edge(conn: &Connection, src: i64, dst: i64, edge_type: &str) {
        conn.execute(
            "INSERT INTO edges(src, dst, edge_type, provenance) VALUES (?1, ?2, ?3, 'syntactic')",
            rusqlite::params![src, dst, edge_type],
        )
        .unwrap();
    }

    #[test]
    fn route_metadata_unnamed_handler_is_zero_and_false() {
        let conn = crate::schema::open_in_memory().unwrap();
        assert_eq!(route_metadata(&conn, "Closure").unwrap(), (0, false, false));
        assert_eq!(
            route_metadata(&conn, "[array handler]").unwrap(),
            (0, false, false)
        );
    }

    #[test]
    fn route_metadata_walks_call_chain_and_detects_db_touch() {
        let conn = crate::schema::open_in_memory().unwrap();
        let handler = insert_node(
            &conn,
            "App\\Http\\Controllers\\PostController::store",
            "app/Http/Controllers/PostController.php",
        );
        let service = insert_node(
            &conn,
            "App\\Services\\PostService::create",
            "app/Services/PostService.php",
        );
        let model_save = insert_node(&conn, "App\\Models\\Post::save", "app/Models/Post.php");
        insert_edge(&conn, handler, service, "CALLS");
        insert_edge(&conn, service, model_save, "CALLS");

        let (depth, touches_db, has_test) = route_metadata(&conn, "PostController::store").unwrap();
        assert_eq!(depth, 2);
        assert!(touches_db); // reaches `Post::save`
        assert!(!has_test);
    }

    #[test]
    fn route_metadata_detects_test_coverage_via_tests_edge() {
        let conn = crate::schema::open_in_memory().unwrap();
        insert_node(
            &conn,
            "App\\Http\\Controllers\\HealthController::index",
            "app/Http/Controllers/HealthController.php",
        );
        // The syntactic tier keys a CALLS/TESTS edge's target by the invoked
        // method's bare local name (a located-nowhere stub, `file = ''`) —
        // same keying `trace.rs` documents and `graph::derive_test_edges`
        // mirrors from the underlying CALLS edge.
        let stub = insert_node(&conn, "index", "");
        let test = insert_node(
            &conn,
            "Tests\\Feature\\HealthTest::test_index",
            "tests/Feature/HealthTest.php",
        );
        insert_edge(&conn, test, stub, "TESTS");

        let (_, _, has_test) = route_metadata(&conn, "HealthController::index").unwrap();
        assert!(has_test);
    }

    #[test]
    fn route_metadata_detects_test_coverage_via_test_dir_caller() {
        let conn = crate::schema::open_in_memory().unwrap();
        insert_node(
            &conn,
            "App\\Http\\Controllers\\HealthController::index",
            "app/Http/Controllers/HealthController.php",
        );
        let stub = insert_node(&conn, "index", "");
        let caller = insert_node(
            &conn,
            "Tests\\Feature\\HealthTest::boot",
            "tests/Feature/HealthTest.php",
        );
        insert_edge(&conn, caller, stub, "CALLS");

        let (_, _, has_test) = route_metadata(&conn, "HealthController::index").unwrap();
        assert!(has_test);
    }

    #[test]
    fn looks_like_db_matches_common_verbs_and_namespaces() {
        assert!(looks_like_db("App\\Models\\Post::save"));
        assert!(looks_like_db(
            "Illuminate\\Database\\Eloquent\\Builder::where"
        ));
        assert!(looks_like_db("Illuminate\\Support\\Facades\\DB::table"));
        assert!(!looks_like_db(
            "App\\Http\\Controllers\\PostController::render"
        ));
    }
}
