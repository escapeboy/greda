//! `usages` — who calls a symbol, with the lines that do it.
//!
//! The answer keeps two things apart. `callers` are calls whose target is known.
//! `possible` are calls to a method of the same name on something whose class is not
//! written down; the reader has to look at those. `templates` are lines in Blade views,
//! which the graph does not parse.

use std::collections::HashMap;
use std::path::Path;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::error::Result;
use crate::model::Provenance;
use crate::trace::{self, Direction, WalkHit};

/// A line of source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    pub line: usize,
    pub code: String,
}

/// A related symbol and where in it the call is.
#[derive(Debug, Clone, Serialize)]
pub struct Usage {
    #[serde(flatten)]
    pub hit: WalkHit,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Line>,
}

/// A line of a template that names the symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TemplateLine {
    pub file: String,
    #[serde(flatten)]
    pub line: Line,
}

/// A symbol and the lines in it that make the call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Caller {
    pub qname: String,
    pub file: String,
    pub calls: Vec<Line>,
}

/// Calls of the same name that were placed on another class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Elsewhere {
    pub target: String,
    pub callers: usize,
    /// Whether the repository defines `target`.
    pub defined: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Callers {
    /// The full name the question resolved to.
    pub symbol: String,
    pub callers: Vec<Usage>,
    pub possible: Vec<Usage>,
    /// Where the repository does not define `symbol` and nothing calls it by its full
    /// name: calls of a method so named that reach nothing the repository defines.
    pub unplaced: Vec<Caller>,
    /// Where the other calls of this name went, first the targets that the repository
    /// does not define: a call that was placed wrongly is in here, never lost.
    pub elsewhere: Vec<Elsewhere>,
    pub elsewhere_total: usize,
    pub templates: Vec<TemplateLine>,
    pub truncated: bool,
}

/// Lines shown per caller.
const LINES: usize = 5;
/// Template lines shown.
const TEMPLATE_LINES: usize = 50;
const MAX_CODE: usize = 200;

/// Callers of `symbol`, up to `depth` hops away.
pub fn callers(
    conn: &Connection,
    root: &Path,
    symbol: &str,
    depth: usize,
    floor: Provenance,
    limit: usize,
) -> Result<Callers> {
    let symbol = trace::canonical(conn, symbol)?;
    let walk = trace::walk(conn, &symbol, Direction::Callers, depth, floor, limit)?;
    let scope = trace::in_file(conn, &symbol)?.map(|(f, n)| (f.to_string(), n.to_string()));
    let in_file = scope.is_some();
    // A function that other files define too: how a call is written tells which it means.
    let shared: Vec<String> = match &scope {
        Some((_, name)) if !name.contains('.') => conn
            .prepare_cached("SELECT DISTINCT file FROM nodes WHERE qname = ?1 AND file != ''")?
            .query_map([name], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?,
        _ => Vec::new(),
    };
    let member = symbol.contains("::") && !in_file;
    let split = in_file || (trace::calls_resolved(conn)? && member);
    let mut files = Files::new(root);
    let mut out = Callers {
        callers: Vec::new(),
        possible: Vec::new(),
        unplaced: Vec::new(),
        elsewhere: Vec::new(),
        elsewhere_total: 0,
        templates: Vec::new(),
        truncated: walk.truncated,
        symbol,
    };
    for hit in walk.hits {
        // Only the first hop is a call to `symbol` itself.
        let calls = if hit.depth == 1 {
            files.calls(conn, &hit.hit.qname, &hit.hit.file, &out.symbol)?
        } else {
            Vec::new()
        };
        // Outside PHP a longer walk goes from name to name, so only a call to the very
        // name is sure.
        let by_name = hit.depth > 1 && crate::graph::names_are_per_file(&hit.hit.file);
        let mut certain = hit.hit.exact || !(split || by_name);
        if let Some((file, name)) = &scope
            && hit.depth == 1
            && shared.len() > 1
            && shared.contains(&hit.hit.file)
        {
            // Its own `save()`, unless it is written `api.save()`.
            certain = hit.hit.file == *file && files.calls_plainly(conn, &hit.hit, name)?;
        }
        let usage = Usage { hit, calls };
        if certain {
            out.callers.push(usage);
        } else {
            out.possible.push(usage);
        }
    }
    if member
        && out.callers.is_empty()
        && out.possible.is_empty()
        && floor <= Provenance::Syntactic
        && trace::definitions(conn, &out.symbol)?.is_empty()
    {
        out.unplaced = unplaced(conn, &mut files, &out.symbol)?.0;
    }
    if split && member {
        out.elsewhere = elsewhere(conn, &out.symbol)?;
        out.elsewhere_total = out.elsewhere.len();
        out.elsewhere.truncate(ELSEWHERE_LISTED);
    }
    if member {
        let templates = Templates::read(root);
        out.templates = templates.uses(trace::local_name(&out.symbol));
        out.templates.truncate(TEMPLATE_LINES);
    }
    Ok(out)
}

/// Other targets listed.
const ELSEWHERE_LISTED: usize = 20;

fn elsewhere(conn: &Connection, symbol: &str) -> Result<Vec<Elsewhere>> {
    let member = format!("::{}", trace::local_name(symbol));
    let mut stmt = conn.prepare_cached(
        "SELECT dst.qname, count(DISTINCT e.src), dst.file != '' FROM nodes dst
           JOIN edges e ON e.dst = dst.id AND e.edge_type = 'CALLS'
          WHERE substr(dst.qname, -length(?1)) = ?1
            AND dst.qname != ?2 AND substr(dst.qname, -length(?2) - 1) != '\\' || ?2
          GROUP BY dst.id ORDER BY 3, 2 DESC, 1",
    )?;
    let rows = stmt.query_map(rusqlite::params![member, symbol], |r| {
        Ok(Elsewhere {
            target: r.get(0)?,
            callers: r.get::<_, i64>(1)? as usize,
            defined: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Callers listed for a name that is not defined: one like `get` has thousands.
pub const UNPLACED_LISTED: usize = 50;

/// The symbols that call something named like `gone` which the repository does not
/// define, and how many there are. Once a method is gone, a call to it may have been
/// placed on a library class its own class extends.
pub(crate) fn unplaced(
    conn: &Connection,
    files: &mut Files<'_>,
    gone: &str,
) -> Result<(Vec<Caller>, usize)> {
    let local = trace::local_name(gone);
    let member = format!("::{local}");
    let mut callers: Vec<(String, String)> = conn
        .prepare_cached(
            "SELECT DISTINCT src.qname, src.file FROM nodes dst
               JOIN edges e ON e.dst = dst.id AND e.edge_type = 'CALLS'
               JOIN nodes src ON src.id = e.src
              WHERE dst.file = '' AND (dst.qname = ?1 OR substr(dst.qname, -length(?2)) = ?2)
              ORDER BY src.file, src.qname",
        )?
        .query_map([local, member.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let total = callers.len();
    callers.truncate(UNPLACED_LISTED);
    let listed = callers
        .into_iter()
        .map(|(qname, file)| {
            let calls = files.calls(conn, &qname, &file, gone)?;
            Ok(Caller { qname, file, calls })
        })
        .collect::<Result<_>>()?;
    Ok((listed, total))
}

/// Source files read for one answer.
pub(crate) struct Files<'a> {
    root: &'a Path,
    lines: HashMap<String, Vec<String>>,
}

impl<'a> Files<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self {
            root,
            lines: HashMap::new(),
        }
    }

    fn get(&mut self, file: &str) -> &[String] {
        let root = self.root;
        self.lines.entry(file.to_string()).or_insert_with(|| {
            crate::registry::file_in_repo(root, file)
                .and_then(|p| std::fs::read(p).ok())
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .filter(|text| !crate::iac::is_withheld(text, file))
                .map(|text| text.lines().map(str::to_string).collect())
                .unwrap_or_default()
        })
    }

    /// Whether `caller` calls `name` as `name()`, not only as `other.name()`.
    fn calls_plainly(
        &mut self,
        conn: &Connection,
        caller: &trace::TraceHit,
        name: &str,
    ) -> Result<bool> {
        let name = regex::escape(name);
        let regex = |pattern: String| Regex::new(&pattern).expect("escaped name");
        let declares = regex(format!(r"\b(?:def|function\*?|func|fn)\s+{name}\b"));
        let plain = regex(format!(r"(?:^|[^\w$.>:]){name}\s*[(<\[]"));
        let (_, lines) = self.span(conn, &caller.qname, &caller.file)?;
        Ok(lines
            .iter()
            .any(|line| plain.is_match(&declares.replace_all(line, ""))))
    }

    /// Whether a file imports from the module `target` is: `from a import main` for
    /// `a.py`, `"x/store"` for `store/q.go`. Files of one Go package need no import.
    pub(crate) fn imports(&mut self, file: &str, target: &str) -> bool {
        let split = |f: &str| {
            let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
            (
                dir.to_string(),
                name.split('.').next().unwrap_or(name).to_string(),
            )
        };
        let ((dir, stem), go) = (split(target), target.ends_with(".go"));
        if go && split(file).0 == dir {
            return true;
        }
        let module = if go || matches!(stem.as_str(), "index" | "__init__") {
            dir.rsplit('/').next().unwrap_or("").to_string()
        } else {
            stem
        };
        if module.is_empty() {
            return false;
        }
        let named = Regex::new(&format!(
            r"(?:^|[^\w-]){}(?:[^\w-]|$)",
            regex::escape(&module)
        ))
        .expect("escaped name");
        self.get(file).iter().any(|line| {
            let line = line.trim_start();
            let import = ["import", "from", "export", "\"", "}"]
                .iter()
                .any(|w| line.starts_with(w))
                || line.contains("require(")
                || line.contains("import(");
            import && named.is_match(line)
        })
    }

    /// The lines of `caller` that call `callee`.
    pub(crate) fn calls(
        &mut self,
        conn: &Connection,
        caller: &str,
        file: &str,
        callee: &str,
    ) -> Result<Vec<Line>> {
        let (first, span) = self.span(conn, caller, file)?;
        Ok(naming(span, first, callee))
    }

    /// The number of the first line of `symbol`, and its lines.
    fn span(&mut self, conn: &Connection, symbol: &str, file: &str) -> Result<(usize, &[String])> {
        let span: Option<(usize, usize)> = conn
            .prepare_cached(
                "SELECT start_line, end_line FROM nodes WHERE qname = ?1 AND file = ?2",
            )?
            .query_row([symbol, file], |r| {
                Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize))
            })
            .optional()?;
        let Some((from, to)) = span else {
            return Ok((1, &[]));
        };
        let lines = self.get(file);
        let span = lines
            .get(from.saturating_sub(1)..to.min(lines.len()))
            .unwrap_or_default();
        Ok((from.max(1), span))
    }
}

/// Lines of `span` (which starts at line `first`) that call `callee`.
fn naming(span: &[String], first: usize, callee: &str) -> Vec<Line> {
    let method = trace::local_name(callee);
    let class = callee.rsplit_once("::").map_or("", |(class, _)| class);
    let short = regex::escape(class.rsplit('\\').next().unwrap_or(class));
    let name = regex::escape(method);
    // `scopeActive` is called as `active`.
    let scope = method.strip_prefix("scope").and_then(|rest| {
        let mut chars = rest.chars();
        let first = chars.next().filter(|c| c.is_uppercase())?;
        Some(first.to_lowercase().chain(chars).collect::<String>())
    });
    let name = match scope {
        Some(scope) => format!("(?:{name}|{})", regex::escape(&scope)),
        None => name,
    };
    let mut patterns = Vec::new();
    if method == "__construct" {
        patterns.push(format!(r"\bnew\s+\\?(?:\w+\\)*{short}\b"));
    }
    patterns.push(format!(
        r#"(?:->|::|\.){name}\b|(?:^|[^\w$]){name}\s*\(|['"]{name}['"]"#
    ));
    // PHP does not mind the case.
    patterns.push(format!(r"(?i)(?:->|::){name}\s*\("));
    // A job is dispatched, an event fired, by its class.
    if !short.is_empty() {
        patterns.push(format!(r"\b{short}\b"));
    }
    let declares = Regex::new(&format!(r"\bfunction\s+&?{name}\s*\(")).expect("escaped name");
    for pattern in patterns {
        let pattern = Regex::new(&pattern).expect("escaped name");
        let found: Vec<Line> = span
            .iter()
            .enumerate()
            .filter(|(_, l)| pattern.is_match(l) && !declares.is_match(l))
            .take(LINES)
            .map(|(i, l)| line(first + i, l))
            .collect();
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

fn line(number: usize, text: &str) -> Line {
    Line {
        line: number,
        code: text.trim().chars().take(MAX_CODE).collect(),
    }
}

/// The Blade views of a repository. The graph does not parse what is written in
/// `{{ }}`, directives and `wire:` attributes.
pub struct Templates(Vec<(String, String)>);

impl Templates {
    pub fn read(root: &Path) -> Self {
        let mut views: Vec<_> = crate::index::php_files(root, SKIP)
            .into_iter()
            .filter(|p| p.to_string_lossy().ends_with(".blade.php"))
            .filter_map(|p| {
                let text = std::fs::read(&p).ok()?;
                let text = String::from_utf8_lossy(&text).into_owned();
                Some((crate::index::rel_path(root, &p), text))
            })
            .collect();
        views.sort();
        Self(views)
    }

    /// Lines that call, read or wire up a member named `name`.
    pub fn uses(&self, name: &str) -> Vec<TemplateLine> {
        let name = regex::escape(name);
        let pattern = Regex::new(&format!(
            r#"(?:->|::|\$wire\.){name}\b|\b(?:wire|x-on):?[\w.:\-]*\s*=\s*["']\s*(?:\$wire\.)?{name}\b"#
        ))
        .expect("escaped name");
        let mut out = Vec::new();
        for (file, text) in &self.0 {
            if !pattern.is_match(text) {
                continue;
            }
            for (i, l) in text.lines().enumerate() {
                if pattern.is_match(l) {
                    out.push(TemplateLine {
                        file: file.clone(),
                        line: line(i + 1, l),
                    });
                }
            }
        }
        out
    }

    /// Every identifier written in a view.
    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.0.iter().flat_map(|(_, text)| {
            text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|w| !w.is_empty())
        })
    }
}

const SKIP: &[&str] = &[".git", "node_modules", "vendor", "storage", ".greda"];

#[cfg(test)]
mod tests {
    use super::*;

    fn found(source: &str, callee: &str) -> Vec<usize> {
        let lines: Vec<String> = source.lines().map(str::to_string).collect();
        naming(&lines, 10, callee).iter().map(|l| l.line).collect()
    }

    #[test]
    fn call_lines_are_found_however_the_call_is_written() {
        assert_eq!(
            found("$a = 1;\n$this->svc?->pay($a);\n$b->payment();", "S::pay"),
            [11]
        );
        assert_eq!(
            found("Order::active()->get();", "M\\Order::scopeActive"),
            [10]
        );
        assert_eq!(found("return new Pay(1);", "J\\Pay::__construct"), [10]);
        assert_eq!(found("Pay::dispatch($o);", "J\\Pay::handle"), [10]);
        assert_eq!(found("->call('save')", "L\\Form::save"), [10]);
        assert_eq!(found("$a = 1;\n$b->Pay();", "S::pay"), [11]);
        assert!(found("public function pay() {", "S::pay").is_empty());
    }

    #[test]
    fn functions_of_one_name_in_several_files_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| std::fs::write(dir.path().join(name), body).unwrap();
        write("a.py", "def main():\n    pass\n\ndef one():\n    main()\n");
        write("b.py", "def main():\n    pass\n\ndef two():\n    main()\n");
        write("c.py", "from a import main\n\ndef three():\n    main()\n");
        let mut store = crate::graph::Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let check = |store: &crate::graph::Store| {
            let conn = store.conn();
            let labels = trace::labels(conn, "main").unwrap();
            let labels: Vec<_> = labels.iter().map(|(_, l)| l.as_str()).collect();
            assert_eq!(labels, ["a.py::main", "b.py::main"]);
            let found =
                callers(conn, dir.path(), "a.py::main", 1, Provenance::Heuristic, 9).unwrap();
            let names = |u: &[Usage]| {
                u.iter()
                    .map(|u| u.hit.hit.qname.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(names(&found.callers), ["one"]);
            assert_eq!(names(&found.possible), ["two", "three"]);
        };
        check(&store);
        for file in ["a.py", "b.py", "c.py"] {
            crate::index::reindex_files(dir.path(), &[file.to_string()], &mut store).unwrap();
            check(&store);
        }
    }

    fn asked(files: &[(&str, &str)], symbol: &str) -> (Vec<String>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        for (file, body) in files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        let mut store = crate::graph::Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let found = callers(
            store.conn(),
            dir.path(),
            symbol,
            1,
            Provenance::Heuristic,
            99,
        )
        .unwrap();
        let names = |u: &[Usage]| {
            u.iter()
                .map(|u| format!("{}::{}", u.hit.hit.file, u.hit.hit.qname))
                .collect()
        };
        (names(&found.callers), names(&found.possible))
    }

    #[test]
    fn a_method_of_a_class_in_several_files_keeps_its_callers() {
        let order = "class Order:\n    def total(self):\n        return 1\n";
        let show = "def show(order):\n    return order.total()\n";
        let files = [("a/m.py", order), ("b/m.py", order), ("v.py", show)];
        for symbol in ["a/m.py::Order.total", "b/m.py::Order.total"] {
            assert_eq!(asked(&files, symbol).1, ["v.py::show"]);
        }
        let (certain, possible) = asked(&files[1..], "b/m.py::Order.total");
        assert_eq!([certain, possible].concat(), ["v.py::show"]);
    }

    #[test]
    fn a_qualified_call_is_not_for_the_function_next_to_it() {
        let form = "import * as api from './api';\nexport function save() { api.save(); }\nexport function submit() { api.save(); }\nexport function own() { save(); }\n";
        let files = [("api.ts", "export function save() {}\n"), ("form.ts", form)];
        let (certain, possible) = asked(&files, "api.ts::save");
        assert!(certain.is_empty());
        assert_eq!(
            possible,
            ["form.ts::own", "form.ts::save", "form.ts::submit"]
        );
        let (certain, _) = asked(&files, "form.ts::save");
        assert_eq!(certain, ["form.ts::own"]);
    }

    #[test]
    fn a_call_that_may_be_for_another_file_is_kept_as_possible() {
        let fallback = "try:\n    from utils import slugify\nexcept ImportError:\n    def slugify(s):\n        return s\n\ndef show(t):\n    return slugify(t)\n";
        let files = [
            ("utils.py", "def slugify(s):\n    return s\n"),
            ("views.py", fallback),
        ];
        assert_eq!(asked(&files, "utils.py::slugify").1, ["views.py::show"]);
        let build = "package p\ntype T struct{}\nfunc (t *T) Build() string { return \"\" }\n";
        let chain = format!("{build}func Render() string {{\n\treturn q().\n\t\tBuild()\n}}\n");
        let files = [("store/q.go", build), ("app/a.go", chain.as_str())];
        assert_eq!(asked(&files, "store/q.go::Build").1, ["app/a.go::Render"]);
    }

    #[test]
    fn a_longer_walk_goes_on_through_a_method() {
        let dir = tempfile::tempdir().unwrap();
        for (file, body) in [
            (
                "m.py",
                "def tax(x):\n    return x\n\nclass Order:\n    def total(self):\n        return tax(1)\n",
            ),
            ("v.py", "def show(order):\n    return order.total()\n"),
        ] {
            std::fs::write(dir.path().join(file), body).unwrap();
        }
        let mut store = crate::graph::Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let found = callers(
            store.conn(),
            dir.path(),
            "tax",
            3,
            Provenance::Heuristic,
            99,
        )
        .unwrap();
        assert_eq!(found.callers[0].hit.hit.qname, "Order.total");
        assert_eq!(found.possible[0].hit.hit.qname, "show");
    }

    #[test]
    fn callers_of_one_name_in_several_files_are_all_listed() {
        let script = "from kit import build\n\ndef main():\n    build()\n";
        let files = [
            ("kit.py", "def build():\n    pass\n"),
            ("a.py", script),
            ("b.py", script),
        ];
        assert_eq!(asked(&files, "build").0, ["a.py::main", "b.py::main"]);
        assert_eq!(
            asked(&files, "kit.py::build").0,
            ["a.py::main", "b.py::main"]
        );
    }

    #[test]
    fn calls_placed_on_another_class_are_reported() {
        let store = crate::graph::Store::open_in_memory().unwrap();
        let mut writer = crate::graph::GraphWriter::new();
        for (from, to) in [("C::go", "Vendor\\P::run"), ("D::go", "App\\A::run")] {
            let edge = crate::model::EdgeRecord {
                src_qname: from.into(),
                dst_qname: to.into(),
                edge_type: crate::model::EdgeType::Calls,
                provenance: Provenance::Typed,
                confidence: 1.0,
            };
            writer
                .apply(store.conn(), &crate::model::GraphOp::Edge(edge))
                .unwrap();
        }
        writer.finish(store.conn()).unwrap();
        for symbol in ["App\\A::run", "A::run"] {
            let found = elsewhere(store.conn(), symbol).unwrap();
            let targets: Vec<_> = found
                .iter()
                .map(|e| (e.target.as_str(), e.callers))
                .collect();
            assert_eq!(targets, [("Vendor\\P::run", 1)]);
        }
    }

    #[test]
    fn templates_name_methods_in_echoes_and_wire_attributes() {
        let views = Templates(vec![(
            "resources/views/a.blade.php".into(),
            "{{ $order->total() }}\n<button wire:click=\"approve(1)\">\n<p>approve</p>".into(),
        )]);
        let at = |name| {
            views
                .uses(name)
                .iter()
                .map(|l| l.line.line)
                .collect::<Vec<_>>()
        };
        assert_eq!(at("total"), [1]);
        assert_eq!(at("approve"), [2]);
        assert!(at("tot").is_empty());
    }
}
