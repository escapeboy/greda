//! What the tools and resources show: search results, symbol cards, the project
//! overview, route chains and health. Everything here reads the graph and the
//! repository of one [`Project`]; nothing writes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

use greda_core::embed::{Encoder, configured_encoder};
use greda_core::graph::Store;
use greda_core::model::Provenance;
use greda_core::registry::{Project, file_in_repo};
use greda_core::trace::{self, Direction};
use greda_core::{Error, Result, community, index, routes, schema, usages};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};

use crate::inputs::{ReadSection, SearchArgs, SearchMode};
use crate::resources::{route_uri, symbol_uri};

/// Most hits a trace returns.
pub const TRACE_LIMIT: usize = 200;

fn invalid(message: String) -> Error {
    Error::InvalidInput(message)
}

pub fn parse_floor(value: Option<&str>) -> Result<Provenance> {
    let Some(value) = value else {
        return Ok(Provenance::Heuristic);
    };
    Provenance::parse(value).ok_or_else(|| {
        invalid(format!(
            "unknown min_provenance `{value}` (heuristic | syntactic | facade | typed | lsp | runtime)"
        ))
    })
}

/// A located definition.
struct Symbol {
    id: i64,
    qname: String,
    label: String,
    file: String,
    start: usize,
    end: usize,
}

fn symbol(conn: &Connection, id: i64) -> Result<Option<Symbol>> {
    Ok(conn
        .prepare_cached(
            "SELECT qname, label, file, start_line, end_line FROM nodes
              WHERE id = ?1 AND file != ''",
        )?
        .query_row([id], |r| {
            let (start, end) = (r.get::<_, i64>(3)?.max(1), r.get::<_, i64>(4)?);
            Ok(Symbol {
                id,
                qname: r.get(0)?,
                label: r.get(1)?,
                file: r.get(2)?,
                start: start as usize,
                end: end.max(start) as usize,
            })
        })
        .optional()?)
}

/// Source files read for one answer, split into lines.
struct Sources<'a> {
    root: &'a Path,
    files: HashMap<String, Vec<String>>,
}

impl<'a> Sources<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            files: HashMap::new(),
        }
    }

    /// Empty if the file is gone, unreadable, outside the repository, or withheld.
    fn lines(&mut self, file: &str) -> &[String] {
        let root = self.root;
        self.files.entry(file.to_string()).or_insert_with(|| {
            file_in_repo(root, file)
                .and_then(|p| std::fs::read(p).ok())
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .filter(|text| !greda_core::iac::is_withheld(text, file))
                .map(|text| text.lines().map(str::to_string).collect())
                .unwrap_or_default()
        })
    }
}

/// The declaration of `s`: its lines up to the body, attributes left out.
fn signature(lines: &[String], s: &Symbol) -> Option<String> {
    let mut out = String::new();
    let span = lines.get(s.start - 1..s.end.min(lines.len()))?;
    let declaration = span
        .iter()
        .map(|l| l.trim())
        .skip_while(|l| l.is_empty() || l.starts_with("#[") || l.starts_with('@'));
    for line in declaration.take(12) {
        let part = line.trim_end_matches('{').trim_end();
        if !out.is_empty() && !part.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
        if line.ends_with(['{', ';', ':', '}']) {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The comment block directly above `s`.
fn docblock(lines: &[String], s: &Symbol) -> Option<String> {
    let above = lines.get(..s.start - 1)?;
    let mut from = above.len();
    while from > 0 && {
        let l = above[from - 1].trim();
        l.starts_with("#[") || l.starts_with('@')
    } {
        from -= 1;
    }
    let end = from;
    if from > 0 && above[from - 1].trim_end().ends_with("*/") {
        from = above[..from]
            .iter()
            .rposition(|l| l.trim_start().starts_with("/*"))?;
    } else {
        while from > 0 && {
            let l = above[from - 1].trim_start();
            l.starts_with("//") || (l.starts_with('#') && !l.starts_with("#!"))
        } {
            from -= 1;
        }
    }
    (from < end).then(|| {
        above[from..end]
            .iter()
            .map(|l| l.trim())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

/// The encoder for query embeddings, loaded on first use and kept.
fn encoder() -> Option<&'static dyn Encoder> {
    static ENCODER: OnceLock<Option<Box<dyn Encoder>>> = OnceLock::new();
    ENCODER
        .get_or_init(|| {
            configured_encoder(false).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "no encoder; search stays lexical");
                None
            })
        })
        .as_deref()
}

fn embeddings(store: &Store) -> i64 {
    greda_core::pipeline::embedding_count(store)
}

/// Candidates pulled before filtering. The vector index allows 4096 neighbours
/// and the fused search asks for four times this many.
const FILTERED_FETCH: usize = 1000;

pub fn search(store: &Store, project: &Project, a: &SearchArgs) -> Result<Value> {
    use greda_core::search::{Mode, search};
    let conn = store.conn();
    let limit = a.limit.unwrap_or(10).clamp(1, 100) as usize;
    let floor = parse_floor(a.min_provenance.as_deref())?;
    let min_degree = a.min_degree.unwrap_or(0) as usize;
    let file = a.file.as_deref().map(FileFilter::parse).transpose()?;
    let filtered = file.is_some() || min_degree > 0 || !a.label.is_empty();
    let fetch = if filtered { FILTERED_FETCH } else { limit };

    let ranked = |encoder, mode| -> Result<Vec<(i64, f64)>> {
        let hits = search(conn, encoder, &a.q, fetch, mode)?;
        Ok(hits.into_iter().map(|h| (h.id, h.score)).collect())
    };
    let mut sources = Sources::new(&project.root);
    let mut note = None;
    let mut matches = HashMap::new();
    let (used, hits) = match a.mode.unwrap_or(SearchMode::Auto) {
        SearchMode::Lexical => ("bm25", ranked(None, Mode::Bm25)?),
        SearchMode::Structural => ("structural", by_name(conn, &a.q, fetch)?),
        SearchMode::Code => {
            let (hits, lines, truncated) = in_code(conn, &mut sources, &a.q, file.as_ref(), fetch)?;
            matches = lines;
            if truncated {
                note = Some("Stopped at the result limit; narrow it with `file` or `label`.");
            }
            ("code", hits)
        }
        mode @ (SearchMode::Auto | SearchMode::Semantic) => {
            let vectors = (embeddings(store) > 0).then(encoder).flatten();
            match (vectors, mode) {
                (Some(e), SearchMode::Semantic) => ("vector", ranked(Some(e), Mode::Vector)?),
                (Some(e), _) => ("rrf", ranked(Some(e), Mode::Rrf)?),
                (None, SearchMode::Semantic) => {
                    return Ok(json!({
                        "project": a.project, "query": a.q, "mode": "vector",
                        "status": "unavailable",
                        "message": "Semantic search needs embeddings. Run `greda index <repo> --embed` with a build that includes an encoder, or use mode `auto`.",
                        "results": [],
                    }));
                }
                (None, _) => ("bm25", ranked(None, Mode::Bm25)?),
            }
        }
    };

    let mut results = Vec::new();
    for (id, score) in hits {
        let Some(s) = symbol(conn, id)? else { continue };
        if !a.label.is_empty() && !a.label.iter().any(|l| l.eq_ignore_ascii_case(&s.label)) {
            continue;
        }
        if file.as_ref().is_some_and(|f| !f.matches(&s.file)) {
            continue;
        }
        let degree = degree(conn, &s, floor)?;
        if degree < min_degree {
            continue;
        }
        let mut hit = json!({
            "qname": s.qname,
            "label": s.label,
            "file": s.file,
            "line": s.start,
            "signature": signature(sources.lines(&s.file), &s),
            "degree": degree,
            "score": score,
            "resource_uri": symbol_uri(&project.name, &s.qname),
        });
        if let Some(lines) = matches.remove(&id) {
            hit["matches"] = json!(lines);
        }
        results.push(hit);
        if results.len() == limit {
            break;
        }
    }
    let mut out = json!({
        "project": a.project, "query": a.q, "mode": used, "results": results,
    });
    if let Some(note) = note {
        out["note"] = json!(note);
    }
    Ok(out)
}

/// A `file` constraint: `~` prefix = regex, otherwise a path or a directory.
struct FileFilter(Regex);

impl FileFilter {
    fn parse(value: &str) -> Result<Self> {
        let pattern = match value.strip_prefix('~') {
            Some(regex) => regex.to_string(),
            None => format!("^{}(/|$)", regex::escape(value.trim_end_matches('/'))),
        };
        Regex::new(&pattern)
            .map(Self)
            .map_err(|e| invalid(format!("`file`: {e}")))
    }

    fn matches(&self, file: &str) -> bool {
        self.0.is_match(file)
    }
}

/// Distinct neighbours over edges at `floor` or better. A call that names no class
/// is attached to the bare method name, so those callers count too.
fn degree(conn: &Connection, s: &Symbol, floor: Provenance) -> Result<usize> {
    let mut stmt = conn.prepare_cached(
        "SELECT dst AS other, provenance FROM edges WHERE src = ?1
         UNION
         SELECT src, provenance FROM edges WHERE dst IN (
             SELECT id FROM nodes WHERE id = ?1 OR (qname = ?2 AND file = ''))",
    )?;
    let rows = stmt.query_map(rusqlite::params![s.id, trace::local_name(&s.qname)], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut seen = HashSet::new();
    for row in rows {
        let (other, provenance) = row?;
        if floor.admits(&provenance) {
            seen.insert(other);
        }
    }
    Ok(seen.len())
}

/// Symbols whose name contains `q`: exact local names first, then shorter ones.
fn by_name(conn: &Connection, q: &str, limit: usize) -> Result<Vec<(i64, f64)>> {
    let mut stmt = conn.prepare(
        "SELECT id, qname FROM nodes
          WHERE file != '' AND label != 'File' AND instr(lower(qname), lower(?1)) > 0",
    )?;
    let mut found: Vec<(i64, String)> = stmt
        .query_map([q], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let rank = |name: &str| {
        let exact = name == q || trace::local_name(name) == q || name.ends_with(&format!("\\{q}"));
        (!exact, name.len())
    };
    found.sort_by(|a, b| rank(&a.1).cmp(&rank(&b.1)).then_with(|| a.1.cmp(&b.1)));
    found.truncate(limit);
    Ok(found
        .into_iter()
        .enumerate()
        .map(|(i, (id, _))| (id, 1.0 / (i as f64 + 1.0)))
        .collect())
}

type CodeHits = (Vec<(i64, f64)>, HashMap<i64, Vec<Value>>, bool);

/// Symbols whose source has a line matching `q`: literal, or a regex after `~`.
fn in_code(
    conn: &Connection,
    sources: &mut Sources,
    q: &str,
    filter: Option<&FileFilter>,
    limit: usize,
) -> Result<CodeHits> {
    /// Matching lines listed per symbol.
    const LINES: usize = 5;
    let pattern = match q.strip_prefix('~') {
        Some(regex) => Regex::new(regex).map_err(|e| invalid(format!("`q`: {e}")))?,
        None => Regex::new(&regex::escape(q)).expect("escaped literal"),
    };
    let files: Vec<String> = conn
        .prepare("SELECT DISTINCT file FROM nodes WHERE file != '' ORDER BY file")?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let mut enclosing = conn.prepare(
        "SELECT id FROM nodes WHERE file = ?1 AND start_line <= ?2 AND end_line >= ?2
          ORDER BY label = 'File', end_line - start_line LIMIT 1",
    )?;
    let mut order = Vec::new();
    let mut matches: HashMap<i64, Vec<Value>> = HashMap::new();
    for file in files {
        if filter.is_some_and(|f| !f.matches(&file)) {
            continue;
        }
        for (i, line) in sources.lines(&file).iter().enumerate() {
            if !pattern.is_match(line) {
                continue;
            }
            let line_no = i as i64 + 1;
            let Some(id) = enclosing
                .query_row(rusqlite::params![file, line_no], |r| r.get::<_, i64>(0))
                .optional()?
            else {
                continue;
            };
            let lines = matches.entry(id).or_default();
            if lines.is_empty() {
                if order.len() == limit {
                    return Ok((order, matches, true));
                }
                order.push((id, 1.0));
            }
            if lines.len() < LINES {
                let text: String = line.trim().chars().take(200).collect();
                lines.push(json!({ "line": line_no, "text": text }));
            }
        }
    }
    Ok((order, matches, false))
}

/// What a symbol name refers to.
pub enum Resolved {
    Missing,
    /// The definition to show; the same qname may be defined in several files.
    One(i64),
    Ambiguous(Vec<Candidate>),
}

pub struct Candidate {
    pub qname: String,
    pub file: String,
}

pub fn resolve(conn: &Connection, name: &str) -> Result<Resolved> {
    let mut first = None;
    let mut candidates: Vec<Candidate> = Vec::new();
    for (id, qname) in trace::labels(conn, name)? {
        let Some(s) = symbol(conn, id)? else { continue };
        first.get_or_insert(id);
        candidates.push(Candidate {
            qname,
            file: s.file,
        });
    }
    Ok(match first {
        None => Resolved::Missing,
        Some(id) if candidates.len() == 1 => Resolved::One(id),
        Some(_) => Resolved::Ambiguous(candidates),
    })
}

pub fn ambiguous(project: &Project, name: &str, candidates: &[Candidate]) -> Value {
    /// Candidates listed; a bare `handle` can have hundreds.
    const LISTED: usize = 25;
    json!({
        "symbol": name,
        "found": false,
        "ambiguous": true,
        "candidates_total": candidates.len(),
        "candidates": candidates.iter().take(LISTED).map(|c| json!({
            "qname": c.qname,
            "file": c.file,
            "resource_uri": symbol_uri(&project.name, &c.qname),
        })).collect::<Vec<_>>(),
        "message": format!("`{name}` names several symbols. Ask again with one of these qnames."),
    })
}

/// The symbol card for definition `id`. No sections = signature, docblock, body.
pub fn card(
    store: &Store,
    project: &Project,
    id: i64,
    sections: &[ReadSection],
    context: usize,
) -> Result<Value> {
    let conn = store.conn();
    let Some(s) = symbol(conn, id)? else {
        return Ok(json!({ "found": false }));
    };
    let wants = |section: ReadSection| {
        if sections.is_empty() {
            use ReadSection::{Body, Docblock, Signature};
            matches!(section, Signature | Docblock | Body)
        } else {
            sections.contains(&section)
        }
    };
    let mut out = json!({
        "found": true,
        "qname": s.qname,
        "label": s.label,
        "file": s.file,
        "start_line": s.start,
        "end_line": s.end,
        "resource_uri": symbol_uri(&project.name, &s.qname),
    });
    let mut sources = Sources::new(&project.root);
    let lines = sources.lines(&s.file);
    if lines.is_empty() {
        out["message"] = json!("The source file is missing or unreadable; the graph may be stale.");
    }
    if wants(ReadSection::Signature) {
        out["signature"] = json!(signature(lines, &s));
    }
    if wants(ReadSection::Docblock) {
        out["docblock"] = json!(docblock(lines, &s));
    }
    if wants(ReadSection::Body) {
        let from = s.start.saturating_sub(context).max(1);
        let to = s.end.saturating_add(context).min(lines.len());
        out["source_start_line"] = json!(from);
        out["source"] = json!(lines.get(from - 1..to).map(|l| l.join("\n")));
    }
    if wants(ReadSection::Callers) {
        put_callers(&mut out, store, project, &s.qname, 1, Provenance::Heuristic)?;
    }
    if wants(ReadSection::Callees) {
        put_callees(&mut out, store, &s.qname, 1, Provenance::Heuristic)?;
    }
    if wants(ReadSection::Types) {
        let name = trace::local_name(&s.qname);
        let name = name.rsplit('\\').next().unwrap_or(name);
        let types =
            greda_semantics::hover::symbol_types(&project.root, &s.file, s.start as u32, name);
        if types.is_none() {
            out["types_note"] =
                json!("No resolved types: this needs a PHP symbol and `intelephense` on PATH.");
        }
        out["types"] = json!(types);
    }
    Ok(out)
}

/// `callers`, `possible` and `templates` of `symbol` ([`usages`]).
/// `hits` without what goes without saying: `exact` when it is,
/// and `depth` in an answer one hop deep. An agent pays for each field it reads.
fn brief(hits: impl serde::Serialize, depth: usize) -> Value {
    let mut hits = json!(hits);
    for hit in hits.as_array_mut().into_iter().flatten() {
        if let Some(hit) = hit.as_object_mut() {
            if hit.get("exact") == Some(&json!(true)) {
                hit.remove("exact");
            }
            if depth == 1 {
                hit.remove("depth");
            }
        }
    }
    hits
}

pub fn put_callers(
    out: &mut Value,
    store: &Store,
    project: &Project,
    symbol: &str,
    depth: usize,
    floor: Provenance,
) -> Result<()> {
    let found = usages::callers(
        store.conn(),
        &project.root,
        symbol,
        depth,
        floor,
        TRACE_LIMIT,
    )?;
    out["callers"] = brief(&found.callers, depth);
    out["callers_truncated"] = json!(found.truncated);
    if !found.possible.is_empty() {
        out["possible"] = brief(&found.possible, depth);
        out["possible_note"] = json!(
            "Same name, but the class of the object is not fully known. The code of each line usually tells."
        );
    }
    if !found.unplaced.is_empty() {
        out["possible"] = json!(found.unplaced);
        out["possible_note"] = json!(
            "The symbol is not defined, but these call a method of this name that the code does not define either. After a rename or removal they are the calls left to change."
        );
    }
    if !found.elsewhere.is_empty() {
        let targets = found.elsewhere.iter().map(|e| {
            let mut target = json!({ "target": e.target, "callers": e.callers });
            if !e.defined {
                target["defined"] = json!(false);
            }
            target
        });
        out["elsewhere"] = targets.collect();
        if found.elsewhere_total > found.elsewhere.len() {
            out["elsewhere_total"] = json!(found.elsewhere_total);
        }
        out["elsewhere_note"] = json!(
            "Same name, placed on another class. If one could be this symbol, ask for the callers of that target."
        );
    }
    if !found.templates.is_empty() {
        out["templates"] = json!(found.templates);
        if found.templates_total > found.templates.len() {
            out["templates_total"] = json!(found.templates_total);
        }
        out["templates_note"] =
            json!("Blade lines that name it, matched by text: the object can be another class.");
    }
    Ok(())
}

pub fn put_callees(
    out: &mut Value,
    store: &Store,
    symbol: &str,
    depth: usize,
    floor: Provenance,
) -> Result<()> {
    let walk = trace::walk(
        store.conn(),
        symbol,
        Direction::Callees,
        depth,
        floor,
        TRACE_LIMIT,
    )?;
    out["callees"] = brief(&walk.hits, depth);
    out["callees_truncated"] = json!(walk.truncated);
    Ok(())
}

pub fn health(store: &Store, project: &Project) -> Result<Value> {
    let conn = store.conn();
    let nodes = store.node_count()?;
    let stale = index::stale_files(&project.root, store)?;
    let vectors = embeddings(store);
    Ok(json!({
        "project": project.name,
        "status": if nodes == 0 { "degraded" } else { "indexed" },
        "root": project.root,
        "schema_version": store.schema_version()?,
        "nodes": nodes,
        "edges": store.edge_count()?,
        "indexed_at": schema::get_meta(conn, "indexed_at")?.and_then(|v| v.parse::<u64>().ok()),
        "stale_files": stale.map(|s| s.len()),
        "provenance_histogram":
            counts(conn, "SELECT provenance, COUNT(*) FROM edges GROUP BY 1 ORDER BY 2 DESC")?,
        "embeddings": vectors,
        // Loading a model just to name its backend would be wasteful.
        "encoder_backend": (vectors > 0)
            .then(encoder)
            .flatten()
            .map(|e| format!("{:?}", e.backend())),
    }))
}

fn counts(conn: &Connection, sql: &str) -> Result<Value> {
    let pairs = conn
        .prepare(sql)?
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, json!(r.get::<_, i64>(1)?)))
        })?
        .collect::<std::result::Result<Map<_, _>, _>>()?;
    Ok(Value::Object(pairs))
}

/// A detected subsystem.
pub struct Cluster {
    pub size: usize,
    pub top_symbols: Vec<String>,
}

/// The project overview, without its [`clusters`].
pub fn architecture(store: &Store, project: &Project) -> Result<Value> {
    const LISTED: usize = 20;
    let conn = store.conn();
    let mut languages: BTreeMap<String, usize> = BTreeMap::new();
    let mut packages: BTreeMap<String, usize> = BTreeMap::new();
    let files: Vec<String> = conn
        .prepare("SELECT DISTINCT file FROM nodes WHERE file != ''")?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let levels = greda_core::layout::module_levels(files.iter().map(String::as_str));
    for file in &files {
        if let Some(lang) = greda_core::parse::Language::from_path(file) {
            *languages.entry(format!("{lang:?}")).or_default() += 1;
        }
        // `app/Domain`, `crates/greda-core`.
        let package = greda_core::layout::module_of(file, levels);
        *packages.entry(package).or_default() += 1;
    }
    let mut packages: Vec<_> = packages.into_iter().collect();
    packages.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let routes = routes::extract(&project.root)?;
    let mains: Vec<Value> = conn
        .prepare(
            "SELECT qname, file FROM nodes
              WHERE file != '' AND label = 'Function'
                AND (qname = 'main' OR substr(qname, -5) = '.main') ORDER BY file LIMIT 20",
        )?
        .query_map([], |r| {
            Ok(json!({ "qname": r.get::<_, String>(0)?, "file": r.get::<_, String>(1)? }))
        })?
        .collect::<std::result::Result<_, _>>()?;
    let hubs: Vec<Value> = conn
        .prepare(
            "SELECT dst.qname, dst.file, COUNT(DISTINCT e.src) AS callers
               FROM edges e JOIN nodes dst ON dst.id = e.dst
              WHERE e.edge_type = 'CALLS' AND dst.file != ''
              GROUP BY dst.id ORDER BY callers DESC, dst.qname LIMIT 12",
        )?
        .query_map([], |r| {
            Ok(json!({
                "symbol": r.get::<_, String>(0)?,
                "file": r.get::<_, String>(1)?,
                "inbound_calls": r.get::<_, i64>(2)?,
            }))
        })?
        .collect::<std::result::Result<_, _>>()?;

    Ok(json!({
        "project": project.name,
        "root": project.root,
        "languages": languages,
        "packages": packages.iter().take(LISTED)
            .map(|(name, files)| json!({ "path": name, "files": files })).collect::<Vec<_>>(),
        "packages_total": packages.len(),
        "symbols_by_label":
            counts(conn, "SELECT label, COUNT(*) FROM nodes WHERE file != '' GROUP BY 1 ORDER BY 2 DESC")?,
        "edges_by_type":
            counts(conn, "SELECT edge_type, COUNT(*) FROM edges GROUP BY 1 ORDER BY 2 DESC")?,
        "entry_points": mains,
        "routes_total": routes.len(),
        "routes": routes.iter().take(LISTED).map(|r| json!({
            "method": r.method, "path": r.path, "handler": r.handler,
            "resource_uri": route_uri(&project.name, &r.method, &r.path),
        })).collect::<Vec<_>>(),
        "top_call_hubs": hubs,
    }))
}

/// The largest Louvain communities of the call graph.
///
/// A syntactic call names only the method. It is attached to the definition when
/// exactly one has that name and left out otherwise: a common name like `make`
/// would tie unrelated code together.
pub fn clusters(conn: &Connection) -> Result<Vec<Cluster>> {
    const LISTED: usize = 12;
    const TOP: usize = 10;
    let mut located: HashMap<i64, String> = HashMap::new();
    let mut by_local: HashMap<String, Option<i64>> = HashMap::new();
    let mut stubs: HashMap<i64, String> = HashMap::new();
    let mut nodes = conn.prepare("SELECT id, qname, file FROM nodes WHERE label != 'File'")?;
    let rows = nodes.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (id, qname, file) = row?;
        if file.is_empty() {
            stubs.insert(id, qname);
        } else {
            by_local
                .entry(trace::local_name(&qname).to_string())
                .and_modify(|only| *only = None)
                .or_insert(Some(id));
            located.insert(id, qname);
        }
    }
    let definition = |id: i64| {
        if located.contains_key(&id) {
            return Some(id);
        }
        by_local.get(stubs.get(&id)?).copied().flatten()
    };
    let calls: Vec<(i64, i64)> = conn
        .prepare("SELECT src, dst FROM edges WHERE edge_type = 'CALLS' ORDER BY src, dst")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let calls: Vec<(i64, i64)> = calls
        .into_iter()
        .filter_map(|(s, d)| Some((definition(s)?, definition(d)?)))
        .collect();
    let mut degree: HashMap<i64, usize> = HashMap::new();
    for (s, d) in &calls {
        *degree.entry(*s).or_default() += 1;
        *degree.entry(*d).or_default() += 1;
    }
    let mut members = community::detect(&calls, 1.0).members();
    members.sort_by_key(|m| std::cmp::Reverse(m.len()));
    Ok(members
        .into_iter()
        .take(LISTED)
        .map(|mut m| {
            m.sort_by_key(|id| (std::cmp::Reverse(degree[id]), *id));
            Cluster {
                size: m.len(),
                top_symbols: m.iter().take(TOP).map(|id| located[id].clone()).collect(),
            }
        })
        .collect())
}

pub fn clusters_json(clusters: &[Cluster]) -> Value {
    clusters
        .iter()
        .map(|c| json!({ "symbols": c.size, "top_symbols": c.top_symbols }))
        .collect()
}

/// Every handler a route names, as `Class::method`.
pub fn route_handlers(root: &Path) -> Result<HashSet<String>> {
    let mut used: HashSet<String> = routes::extract(root)?
        .into_iter()
        .map(|r| r.handler)
        .collect();
    // The graph does not see `wire:click="approve"` or `{{ $order->total() }}`.
    used.extend(usages::Templates::read(root).words().map(str::to_string));
    Ok(used)
}

/// A route, its handler, and what the handler calls.
pub fn route_chain(store: &Store, project: &Project, method: &str, path: &str) -> Result<Value> {
    const DEPTH: usize = 3;
    let conn = store.conn();
    let wanted = path.trim_matches('/');
    let found = routes::extract(&project.root)?.into_iter().find(|r| {
        r.path.trim_matches('/') == wanted
            && (r.method.eq_ignore_ascii_case(method) || r.method == "ANY")
    });
    let Some(route) = found else {
        return Ok(json!({
            "project": project.name, "method": method, "path": path, "found": false,
            "message": "No such route in `routes/`. Paths are as written there, without group prefixes.",
        }));
    };
    let (depth, touches_db, has_test) = routes::route_metadata(conn, &route.handler)?;
    let mut out = json!({
        "project": project.name,
        "found": true,
        "method": route.method,
        "path": route.path,
        "handler": route.handler,
        "file": route.file,
        "line": route.line,
        "call_depth": depth,
        "touches_db": touches_db,
        "has_test": has_test,
    });
    if let Resolved::One(id) = resolve(conn, &route.handler)? {
        use ReadSection::{Body, Docblock, Signature};
        out["handler_symbol"] = card(store, project, id, &[Signature, Docblock, Body], 0)?;
        let walk = trace::walk(
            conn,
            &route.handler,
            Direction::Callees,
            DEPTH,
            Provenance::Heuristic,
            TRACE_LIMIT,
        )?;
        out["call_chain"] = json!(walk.hits);
        out["call_chain_truncated"] = json!(walk.truncated);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_added_after_indexing_is_not_shown() {
        let repo = tempfile::tempdir().unwrap();
        let file = repo.path().join("web.yaml");
        std::fs::write(&file, "kind: Service\n").unwrap();
        assert_eq!(Sources::new(repo.path()).lines("web.yaml").len(), 1);
        std::fs::write(&file, "kind: Service\n---\nkind: Secret\n").unwrap();
        assert!(Sources::new(repo.path()).lines("web.yaml").is_empty());
    }
}
