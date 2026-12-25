//! `usages` — who calls a symbol, with the lines that do it.
//!
//! The answer keeps two things apart. `callers` are calls whose target is known.
//! `possible` are calls to a method of the same name on something whose class is not
//! written down; the reader has to look at those. `templates` are lines in Blade views,
//! which the graph does not parse.

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::LazyLock;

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
    /// All of them; `templates` has the first [`TEMPLATE_LINES`].
    pub templates_total: usize,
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
    let in_file = trace::in_file(conn, &symbol)?.is_some();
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
        templates_total: 0,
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
        let certain = hit.hit.exact || !(split || by_name);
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
    let class = !member && !in_file && out.symbol.contains('\\');
    if member || class {
        let templates = Templates::read(root);
        out.templates = match class {
            true => templates.uses_class(&out.symbol),
            false => templates.uses(trace::local_name(&out.symbol)),
        };
        out.templates_total = out.templates.len();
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
    parsed: HashMap<String, Rc<Parsed>>,
    uses: HashMap<String, Rc<Uses>>,
}

/// A file as [`Files::written`] and [`Files::means`] need it for each test in it.
struct Parsed {
    imports: Vec<Import>,
    /// See [`code_lines`]. Without the imports.
    code: Vec<String>,
    /// The lines of `code` outside functions and classes, for names bound for the whole file.
    top: Vec<String>,
    /// Names it puts something else in place of: `charge` for `patch("shop.charge")`.
    replaced: Vec<String>,
    /// Modules it puts something else in place of: `vi.mock("./api")`.
    mocked: Vec<Import>,
}

impl Parsed {
    /// From how many places the file imports something as `name`.
    fn sources(&self, name: &str) -> usize {
        let bound = self
            .imports
            .iter()
            .filter(|i| i.bound.as_deref() == Some(name));
        let mut from: Vec<&str> = bound.map(|i| i.module.as_str()).collect();
        from.sort();
        from.dedup();
        from.len()
    }
}

/// The ways a name is used in a line.
struct Uses {
    /// `x.name(`
    call: Regex,
    /// Other than `name(` and `name.`
    other: Regex,
    /// `name = 1` at the top level.
    at_the_top: Regex,
}

impl Uses {
    fn of(name: &str) -> Self {
        let name = regex::escape(name);
        let regex = |r: String| Regex::new(&r).expect("escaped name");
        Self {
            call: regex(format!(r"(?:^|[^\w.)\]])([\w.]+)\.{name}\s*\(")),
            other: regex(format!(
                r"(?:^|[^\w$.]){name}(?:\s*[^\w\s(.]|\s+[\w(]|\s*$)"
            )),
            at_the_top: regex(format!(
                r"^(?:(?:export\s+)?(?:const|let|var)\s+)?(?:[\w(*][\w\s,(*]*,\s*|(?:\w+\s*=\s*)+)?[(*]*{name}\b(?:\s*:|[\s\w,)*]*=[^=])|^(?:async\s+)?with\s.*\sas\s+\(?(?:[\w\s,]*\W)?{name}\b|^(?:async\s+)?for\s+(?:[\w\s,(*]*\W)?{name}\b[\w\s,)]*\sin\s|^\s*global\s(?:.*\W)?{name}\b"
            )),
        }
    }
}

impl<'a> Files<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self {
            root,
            lines: HashMap::new(),
            parsed: HashMap::new(),
            uses: HashMap::new(),
        }
    }

    fn parsed(&mut self, file: &str) -> Rc<Parsed> {
        if let Some(parsed) = self.parsed.get(file) {
            return parsed.clone();
        }
        let text = self.get(file).join("\n");
        let code: Vec<String> = code_lines(&without_imports(&text)).collect();
        let mut replaced = replaced(&text);
        if file.ends_with(".py") {
            // What a `conftest.py` patches, it patches for the tests beside and below it.
            let mut dir = dir_of(file);
            loop {
                let conftest = match dir {
                    "" => "conftest.py".to_string(),
                    _ => format!("{dir}/conftest.py"),
                };
                replaced.extend(self::replaced(&self.get(&conftest).join("\n")));
                if dir.is_empty() {
                    break;
                }
                dir = dir_of(dir);
            }
        }
        let modules = PY_MOCK.captures_iter(&text).map(|c| Import {
            module: c[1].replace('.', "/"),
            from: Root::Unknown,
            bound: None,
            names: Vec::new(),
        });
        let parsed = Rc::new(Parsed {
            imports: imports(file, &text),
            top: match file.ends_with(".py") {
                true => python_top(&code),
                false => code.clone(),
            },
            code,
            replaced,
            mocked: JS_MOCK
                .captures_iter(&text)
                .map(|c| js_import(file, &c[1], ""))
                .chain(modules)
                .collect(),
        });
        self.parsed.insert(file.to_string(), parsed.clone());
        parsed
    }

    fn uses(&mut self, name: &str) -> Rc<Uses> {
        let uses = self.uses.entry(name.to_string());
        uses.or_insert_with(|| Rc::new(Uses::of(name))).clone()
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

    /// Whether `call` in `file` is for the function `target`, by what the file imports, and
    /// for none of the other definitions of that name in `all`. Never for a method: a name
    /// does not tell the class of `x` in `x.get()`.
    pub(crate) fn means(
        &mut self,
        file: &str,
        call: &Written,
        target: &Definition,
        all: &[Definition],
    ) -> bool {
        let name = target.qname.as_str();
        let parsed = self.parsed(file);
        let imports = &parsed.imports;
        let mut mocked = parsed.mocked.iter();
        if mocked.any(|m| m.found_from(file, &target.file).is_some()) {
            return false;
        }
        let mut fits: Vec<(&Definition, bool, Vec<&Import>)> = Vec::new();
        for d in all.iter().filter(|d| d.qname == name && !d.method) {
            let package = d.file.ends_with(".go") && dir_of(file) == dir_of(&d.file);
            let from = match self.go_package(&d.file) {
                Some(path) => imports.iter().filter(|i| i.module == path).collect(),
                None => imports
                    .iter()
                    .filter(|i| {
                        i.found_from(file, &d.file).is_some_and(|start| {
                            // Inside a package `import redis` is not the file next to it.
                            i.from == Root::Repository || !self.is_python_package(start)
                        })
                    })
                    .collect(),
            };
            fits.push((d, d.file == file || package, from));
        }
        let only = |used: &dyn Fn(&Import) -> bool, plain: bool| {
            let mut meant = fits
                .iter()
                .filter(|(_, own, from)| (plain && *own) || from.iter().any(|i| used(i)));
            meant.next().is_some_and(|(d, ..)| *d == target) && meant.next().is_none()
        };
        (call.plain && only(&|i| i.brings(name), true))
            || call
                .receivers
                .iter()
                .any(|r| only(&|i| i.bound.as_ref() == Some(r), false))
    }

    /// Whether `file` has a method `name`: `func (s *Server) check()`.
    pub(crate) fn is_go_method(&mut self, file: &str, name: &str) -> bool {
        file.ends_with(".go")
            && self.get(file).iter().any(|l| {
                l.strip_prefix("func (")
                    .and_then(|l| l.split_once(')'))
                    .and_then(|(_, l)| l.trim_start().strip_prefix(name))
                    .is_some_and(|l| l.starts_with(['(', '[']))
            })
    }

    fn is_python_package(&self, dir: &str) -> bool {
        let init = match dir {
            "" => "__init__.py".to_string(),
            _ => format!("{dir}/__init__.py"),
        };
        crate::registry::file_in_repo(self.root, &init).is_some_and(|p| p.is_file())
    }

    /// How `caller` writes its calls of `name`, without those where the name before the
    /// bracket or the dot can be a variable, a parameter or a function of its own.
    pub(crate) fn written(
        &mut self,
        conn: &Connection,
        caller: &str,
        file: &str,
        name: &str,
        plain: bool,
        qualified: bool,
    ) -> Result<Written> {
        let parsed = self.parsed(file);
        let mut receivers = match qualified {
            true => self.receivers(conn, caller, file, name)?,
            false => Vec::new(),
        };
        // No other can lead to a definition.
        receivers.retain(|r| parsed.imports.iter().any(|i| i.bound.as_ref() == Some(r)));
        let body = match caller == file {
            true => String::new(),
            false => self.outermost(conn, caller, file)?.join("\n"),
        };
        let mut own = |used: &str| {
            let used = used.split('.').next().unwrap_or(used);
            let uses = self.uses(used);
            let other = |l: &str| uses.other.is_match(l);
            (caller == file && parsed.code.iter().any(|l| other(l)))
                || (body.contains(used) && code_lines(&body).any(|l| other(&l)))
                || parsed.top.iter().any(|l| uses.at_the_top.is_match(l))
                || parsed.replaced.iter().any(|n| n == used)
                || parsed.sources(used) > 1
        };
        if parsed.replaced.iter().any(|n| n == name) {
            return Ok(Written::default());
        }
        Ok(Written {
            plain: plain && !own(name),
            receivers: receivers.into_iter().filter(|r| !own(r)).collect(),
        })
    }

    /// The lines of the function around `caller`, or of itself: `caller` can use its parameters.
    fn outermost(&mut self, conn: &Connection, caller: &str, file: &str) -> Result<&[String]> {
        let around: Option<String> = conn
            .prepare_cached(
                "SELECT o.qname FROM nodes n JOIN nodes o ON o.file = n.file
                    AND o.start_line <= n.start_line AND o.end_line >= n.end_line
                  WHERE n.qname = ?1 AND n.file = ?2 AND o.label IN ('Function', 'Method')
                  ORDER BY o.start_line, o.end_line DESC LIMIT 1",
            )?
            .query_row([caller, file], |r| r.get(0))
            .optional()?;
        Ok(self
            .span(conn, around.as_deref().unwrap_or(caller), file)?
            .1)
    }

    /// What stands before `.name(` in `caller`: `api` for `api.save()`.
    fn receivers(
        &mut self,
        conn: &Connection,
        caller: &str,
        file: &str,
        name: &str,
    ) -> Result<Vec<String>> {
        let uses = self.uses(name);
        // Code outside any function, and in the closures of a JavaScript test.
        let lines = match caller == file {
            true => self.get(file),
            false => self.span(conn, caller, file)?.1,
        };
        let mut found: Vec<String> = lines
            .iter()
            .flat_map(|l| uses.call.captures_iter(l).map(|c| c[1].to_string()))
            .collect();
        found.sort();
        found.dedup();
        Ok(found)
    }

    /// The path other packages import the package of `file` by, from its `go.mod`.
    fn go_package(&mut self, file: &str) -> Option<String> {
        if !file.ends_with(".go") {
            return None;
        }
        let package = dir_of(file);
        let mut root = package;
        loop {
            let go_mod = match root {
                "" => "go.mod".to_string(),
                _ => format!("{root}/go.mod"),
            };
            let module = self.get(&go_mod).iter().find_map(|line| {
                let name = line.trim().strip_prefix("module ")?;
                Some(
                    name.split("//")
                        .next()?
                        .trim()
                        .trim_matches('"')
                        .to_string(),
                )
            });
            if let Some(module) = module {
                let below = package[root.len()..].trim_start_matches('/');
                return Some(match below {
                    "" => module,
                    _ => format!("{module}/{below}"),
                });
            }
            if root.is_empty() {
                return None;
            }
            root = dir_of(root);
        }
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

/// Where a name is defined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Definition {
    pub file: String,
    pub qname: String,
    /// It is called on an object. A Go method has a bare name.
    pub method: bool,
}

/// How a caller writes a call.
#[derive(Debug, Default)]
pub(crate) struct Written {
    /// `name()`.
    pub plain: bool,
    /// See [`Files::receivers`].
    pub receivers: Vec<String>,
}

fn dir_of(file: &str) -> &str {
    file.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// One module a file imports.
#[derive(Debug)]
struct Import {
    /// A path: `shop/services`.
    module: String,
    from: Root,
    /// The name the module has in the file: `s` for `import services as s`.
    bound: Option<String>,
    /// What is taken from it under its own name. `*`: everything.
    names: Vec<String>,
}

/// Where the path of an [`Import`] starts.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Root {
    /// The root of the repository.
    Repository,
    /// The directory with the sources: `@/shop/api`.
    Inside,
    /// Not known. It can be a package from elsewhere: `json`.
    Unknown,
}

impl Import {
    /// Whether it lets the file write `name()`.
    fn brings(&self, name: &str) -> bool {
        self.bound.as_deref() == Some(name) || self.names.iter().any(|n| n == name || n == "*")
    }

    /// The directory from which `target` is the module, for an import in `file`. Not for Go.
    fn found_from<'t>(&self, file: &str, target: &'t str) -> Option<&'t str> {
        let (dir, base) = target.rsplit_once('/').unwrap_or(("", target));
        // `./user.service` is `user.service.ts`, and `./api` is not `api.mock.ts`.
        let stem = base.rsplit_once('.').map_or(base, |(stem, _)| stem);
        let stem = stem.strip_suffix(".d").unwrap_or(stem);
        let path = match stem {
            "index" | "__init__" => dir,
            _ => &target[..target.len() - base.len() + stem.len()],
        };
        let start = path.strip_suffix(self.module.as_str())?;
        if self.module.is_empty() || !(start.is_empty() || start.ends_with('/')) {
            return None;
        }
        let start = start.trim_end_matches('/');
        let python = file.ends_with(".py");
        let found = match self.from {
            Root::Repository => start.is_empty(),
            // `json` is the library, not `app/json.py`.
            Root::Unknown if python && is_python_library(&self.module) => false,
            Root::Unknown if !self.module.contains('/') => {
                python && (start.is_empty() || start == dir_of(file))
            }
            // Found from the directory of the file or one above it, or from `src` there:
            // two services of one repository often have the same paths inside.
            Root::Inside | Root::Unknown => {
                let start = match start.rsplit_once('/') {
                    Some((above, "src")) => above,
                    None if start == "src" => "",
                    _ => start,
                };
                start.is_empty() || dir_of(file) == start || file.starts_with(&format!("{start}/"))
            }
        };
        found.then_some(start)
    }
}

/// `text` with its import statements blanked out, for [`Files::written`].
fn without_imports(text: &str) -> String {
    [&PY_FROM, &PY_IMPORT, &JS_FROM, &JS_CALL]
        .iter()
        .fold(text.to_string(), |text, import| {
            import.replace_all(&text, "").into_owned()
        })
}

/// The lines of `text` without strings and comments.
fn code_lines(text: &str) -> impl Iterator<Item = String> {
    static NOT_CODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`[^`]*`|//.*$|#.*$"#).unwrap()
    });
    text.lines()
        .map(|l| NOT_CODE.replace_all(l, "\"\"").into_owned())
}

fn is_python_library(module: &str) -> bool {
    let first = module.split('/').next().unwrap_or(module);
    PYTHON_LIBRARY.split_whitespace().any(|name| name == first)
}

/// `sys.stdlib_module_names` of Python 3.11.
const PYTHON_LIBRARY: &str = "abc aifc antigravity argparse array ast asynchat asyncio asyncore atexit audioop base64 bdb binascii bisect builtins bz2 cProfile calendar cgi cgitb chunk cmath cmd code codecs codeop collections colorsys compileall concurrent configparser contextlib contextvars copy copyreg crypt csv ctypes curses dataclasses datetime dbm decimal difflib dis distutils doctest email encodings ensurepip enum errno faulthandler fcntl filecmp fileinput fnmatch fractions ftplib functools gc genericpath getopt getpass gettext glob graphlib grp gzip hashlib heapq hmac html http idlelib imaplib imghdr imp importlib inspect io ipaddress itertools json keyword lib2to3 linecache locale logging lzma mailbox mailcap marshal math mimetypes mmap modulefinder msilib msvcrt multiprocessing netrc nis nntplib nt ntpath nturl2path numbers opcode operator optparse os ossaudiodev pathlib pdb pickle pickletools pipes pkgutil platform plistlib poplib posix posixpath pprint profile pstats pty pwd py_compile pyclbr pydoc pydoc_data pyexpat queue quopri random re readline reprlib resource rlcompleter runpy sched secrets select selectors shelve shlex shutil signal site smtpd smtplib sndhdr socket socketserver spwd sqlite3 sre_compile sre_constants sre_parse ssl stat statistics string stringprep struct subprocess sunau symtable sys sysconfig syslog tabnanny tarfile telnetlib tempfile termios textwrap this threading time timeit tkinter token tokenize tomllib trace traceback tracemalloc tty turtle turtledemo types typing unicodedata unittest urllib uu uuid venv warnings wave weakref webbrowser winreg winsound wsgiref xdrlib xml xmlrpc zipapp zipfile zipimport zlib zoneinfo";

static PY_FROM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*from[ \t]+(\.*)([\w.]*)[ \t]+import[ \t]*(\([^)]*\)|[^\n#]*)").unwrap()
});
static PY_IMPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*import[ \t]+([^\n#]*)").unwrap());
static GO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^[ \t]*(?:import[ \t]+)?(?:([\w.]+)[ \t]+)?"([^"\s]+)"[ \t]*(?://.*)?$"#)
        .unwrap()
});
static JS_FROM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^[ \t]*(?:import|export)\s+([^'";]*?)\s*from\s*['"]([^'"]+)['"]"#).unwrap()
});
static JS_CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
            r#"\b(?:const|let|var)\s+(\{[^}]*\}|[\w$]+)\s*=\s*(?:await\s+)?(?:require|import)\(\s*['"]([^'"]+)['"]"#,
        )
        .unwrap()
});

static REPLACED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\b(?:patch|setattr|spyOn)(?:\.object)?\(\s*(?:[\w.]+\s*,\s*)?['"]([\w.]+)['"]|\.(\w+)\s*=\s*(?:\w+\.)?\w*Mock\("#,
    )
    .unwrap()
});
static JS_MOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(?:vi|jest)\.(?:mock|doMock|unstable_mockModule)(?:<[\s\S]{0,400}?>)?\(\s*(?:import\(\s*)?['"]([^'"]+)['"]"#)
        .unwrap()
});

static PY_MOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bpatch\.multiple\(\s*['"]([\w.]+)['"]"#).unwrap());

/// See [`Parsed::replaced`].
fn replaced(text: &str) -> Vec<String> {
    static BY_VARIABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bpatch\(\s*[A-Za-z_]\w*\s*[,)]").unwrap());
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"['"](?:\w+\.)+(\w+)['"]"#).unwrap());
    let mut names: Vec<String> = REPLACED
        .captures_iter(text)
        .filter_map(|c| c.iter().skip(1).flatten().next())
        .map(|name| local_part(name.as_str()).to_string())
        .collect();
    // `patch(TARGET)`: any path in the file can be the target.
    if BY_VARIABLE.is_match(text) {
        names.extend(PATH.captures_iter(text).map(|c| c[1].to_string()));
    }
    names
}

/// See [`Parsed::top`]. Lines in an `if` or `try` lose their indentation, and those that
/// continue a call are left out.
fn python_top(code: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let (mut open, mut in_block) = (0i32, false);
    for l in code.iter().filter(|l| !l.trim().is_empty()) {
        let starts = |c: char| c.is_alphabetic() || c == '_' || c == '@';
        if l.starts_with(starts) || (open <= 0 && l.starts_with(['(', '[', '*'])) {
            open = 0;
            in_block = ["def ", "async def ", "class ", "@"]
                .iter()
                .any(|b| l.starts_with(b));
        }
        let l = l.trim_start();
        if (open <= 0 && !in_block) || l.starts_with("global ") {
            out.push(l.to_string());
        }
        for c in l.chars() {
            match c {
                '(' | '[' | '{' => open += 1,
                ')' | ']' | '}' => open -= 1,
                _ => {}
            }
        }
    }
    out
}

/// The part after the last dot.
fn local_part(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// `a as b, c` is `a` under the name `b`, and `c`.
fn listed(list: &str) -> Vec<(String, String)> {
    list.split([',', '(', ')', '\n', '{', '}'])
        .map(|n| n.trim().trim_start_matches("type "))
        .filter(|n| !n.starts_with('#'))
        .filter_map(|n| {
            let mut words = n.split([' ', '\t', ':']).filter(|w| !w.is_empty());
            let name = words.next().filter(|n| *n != "\\")?;
            let alias = words.find(|w| *w != "as").unwrap_or(name);
            Some((name.to_string(), alias.to_string()))
        })
        .collect()
}

fn unchanged(names: Vec<(String, String)>) -> Vec<String> {
    let same = names.into_iter().filter(|(name, alias)| name == alias);
    same.map(|(name, _)| name).collect()
}

/// `taken` from the module `path` in a JavaScript or TypeScript `file`.
fn js_import(file: &str, path: &str, taken: &str) -> Import {
    let dir = dir_of(file);
    let from = match path {
        _ if path.starts_with('.') => Root::Repository,
        _ if path.starts_with("@/") || path.starts_with("~/") => Root::Inside,
        _ => Root::Unknown,
    };
    let mut parts: Vec<&str> = match from {
        Root::Repository => dir.split('/').filter(|d| !d.is_empty()).collect(),
        _ => Vec::new(),
    };
    for part in path
        .trim_start_matches("@/")
        .trim_start_matches("~/")
        .split('/')
    {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            _ => parts.push(part),
        }
    }
    let mut module = parts.join("/");
    for end in [".js", ".jsx", ".ts", ".tsx", ".mjs", ".vue", "/index"] {
        if let Some(short) = module.strip_suffix(end) {
            module = short.to_string();
        }
    }
    // `api, { save }`, `* as api`, `{ save as s }`
    let (whole, names) = match taken.split_once('{') {
        Some((whole, names)) => (whole, names),
        None => (taken, ""),
    };
    let whole = whole
        .trim()
        .trim_start_matches("type ")
        .trim_end_matches(',');
    let whole = whole.trim_start_matches("* as ").trim();
    Import {
        module,
        from,
        bound: (!whole.is_empty()).then(|| whole.to_string()),
        names: unchanged(listed(names)),
    }
}

/// The modules `text`, the content of `file`, imports. Python, Go, JavaScript and TypeScript.
fn imports(file: &str, text: &str) -> Vec<Import> {
    let dir = dir_of(file);
    let mut out = Vec::new();
    if file.ends_with(".py") {
        for c in PY_FROM.captures_iter(text) {
            let (dots, path) = (c[1].len(), c[2].replace('.', "/"));
            let above = (1..dots).fold(dir, |d, _| d.rsplit_once('/').map_or("", |(up, _)| up));
            let join = |a: &str, b: &str| match a.is_empty() || b.is_empty() {
                true => format!("{a}{b}"),
                false => format!("{a}/{b}"),
            };
            let module = if dots == 0 { path } else { join(above, &path) };
            let names = listed(&c[3]);
            let from = if dots > 0 {
                Root::Repository
            } else {
                Root::Unknown
            };
            for (name, alias) in &names {
                out.push(Import {
                    module: join(&module, name),
                    from,
                    bound: Some(alias.clone()),
                    names: Vec::new(),
                });
            }
            out.push(Import {
                module,
                from,
                bound: None,
                names: unchanged(names),
            });
        }
        for c in PY_IMPORT.captures_iter(text) {
            out.extend(listed(&c[1]).into_iter().map(|(module, alias)| Import {
                module: module.replace('.', "/"),
                from: Root::Unknown,
                bound: Some(alias),
                names: Vec::new(),
            }));
        }
    } else if file.ends_with(".go") {
        out.extend(GO.captures_iter(text).map(|c| {
            let path = &c[2];
            // `x.org/store/v2` is the package `store`.
            let version = |p: &&str| {
                p.strip_prefix('v')
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            };
            let last = path.rsplit('/').find(|p| !version(p)).unwrap_or(path);
            Import {
                module: path.to_string(),
                from: Root::Unknown,
                bound: Some(c.get(1).map_or(last, |alias| alias.as_str()).to_string()),
                names: Vec::new(),
            }
        }));
    } else {
        let mut add = |path: &str, taken: &str| out.push(js_import(file, path, taken));
        for c in JS_FROM.captures_iter(text) {
            add(&c[2], &c[1]);
        }
        for c in JS_CALL.captures_iter(text) {
            add(&c[2], &c[1]);
        }
    }
    out
}

/// Lines of `span` (which starts at line `first`) that call `callee`.
fn naming(span: &[String], first: usize, callee: &str) -> Vec<Line> {
    if !callee.contains("::")
        && let Some((_, class)) = callee.rsplit_once('\\')
    {
        let named = Regex::new(&format!(r"\b{}\b", regex::escape(class))).expect("escaped name");
        let lines = span.iter().enumerate().filter(|(_, l)| named.is_match(l));
        return lines.take(LINES).map(|(i, l)| line(first + i, l)).collect();
    }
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
/// `{{ }}`, directives and `wire:` attributes, nor the code a `Blade::directive` returns
/// as a string.
pub struct Templates(Vec<(String, String)>);

impl Templates {
    pub fn read(root: &Path) -> Self {
        let mut views: Vec<_> = crate::index::php_files(root, SKIP)
            .into_iter()
            .filter_map(|p| {
                let text = std::fs::read(&p).ok()?;
                let mut text = String::from_utf8_lossy(&text).into_owned();
                if !p.to_string_lossy().ends_with(".blade.php") {
                    if !text.contains("directive(") {
                        return None;
                    }
                    text = generated_code(&text);
                }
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

    /// Lines that use the class `qname`, in the views that name it in full.
    pub fn uses_class(&self, qname: &str) -> Vec<TemplateLine> {
        let Some((_, short)) = qname.rsplit_once('\\') else {
            return Vec::new();
        };
        // Not `Vendor\App\Prices`, nor `App\Prices\Item`.
        let full = format!(r"(?:^|[^\w\\])\\?{}", regex::escape(qname));
        let imported = Regex::new(&format!(r"{full}(?:[^\w\\]|$)")).expect("escaped name");
        let short = regex::escape(short);
        let used = Regex::new(&format!(
            r"{full}(?:[^\w\\]|$)|(?:^|[^\\\w$]){short}::|\bnew\s+{short}\b"
        ))
        .expect("escaped name");
        let mut out = Vec::new();
        for (file, text) in self.0.iter().filter(|(_, text)| imported.is_match(text)) {
            for (i, l) in text.lines().enumerate().filter(|(_, l)| used.is_match(l)) {
                out.push(TemplateLine {
                    file: file.clone(),
                    line: line(i + 1, l),
                });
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

/// `text` with only the lines of PHP code in strings: from a `<?php` that does not open the
/// file to its `?>`.
fn generated_code(text: &str) -> String {
    static FUNCTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bfunction\s+\w").unwrap());
    let mut left = 0;
    let lines = text.lines().enumerate().map(|(i, l)| {
        let start = l.find("<?php").or_else(|| l.find("<?="));
        if start.is_some() && i > 0 {
            left = GENERATED_LINES;
        } else if FUNCTION.is_match(l) {
            left = 0;
        }
        let inside = left > 0;
        left = match l.rfind("?>") {
            Some(end) if start.is_none_or(|start| end > start) => 0,
            // `str_replace('<?php', '', $e);` ends where it starts.
            _ if start.is_some_and(|at| l[..at].contains(['"', '\''])) && l.ends_with(';') => 0,
            _ => left.saturating_sub(1),
        };
        if inside { l } else { "" }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Where the `?>` is not found, the code is taken to be no longer than this.
const GENERATED_LINES: usize = 10;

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
    fn a_class_is_found_where_its_constants_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let view = "@php use App\\Prices; @endphp\n{{-- see Prices --}}\n{{ Prices::ANNUAL }}\n{{ $Prices::X }}\n{{ \\Vendor\\App\\Prices::X . App\\Prices\\Item::X . \\App\\PricesList::X }}\n{{ \\App\\Prices::X }}\n\\App\\Prices::of();\n";
        std::fs::write(dir.path().join("a.blade.php"), view).unwrap();
        let other = "@php use Shop\\Prices; @endphp\n{{ Prices::ANNUAL }}\n";
        std::fs::write(dir.path().join("b.blade.php"), other).unwrap();
        let uses = Templates::read(dir.path()).uses_class("App\\Prices");
        let uses: Vec<_> = uses
            .iter()
            .map(|u| (u.file.as_str(), u.line.line))
            .collect();
        assert_eq!(
            uses,
            [
                ("a.blade.php", 1),
                ("a.blade.php", 3),
                ("a.blade.php", 6),
                ("a.blade.php", 7)
            ]
        );
        assert_eq!(found("$a = 1;\nPrices::ANNUAL;", "App\\Prices"), [11]);
    }

    #[test]
    fn code_a_blade_directive_returns_is_a_template_line() {
        let dir = tempfile::tempdir().unwrap();
        let provider = "<?php\nBlade::directive('money', function ($e) {\n    Log::format($e);\n    return \"<?php echo Money::format($e); ?>\";\n});\n";
        std::fs::write(dir.path().join("P.php"), provider).unwrap();
        std::fs::write(dir.path().join("Q.php"), "<?php\nMoney::format(1);\n").unwrap();
        let uses = Templates::read(dir.path()).uses("format");
        let uses: Vec<_> = uses
            .iter()
            .map(|u| (u.file.as_str(), u.line.line))
            .collect();
        assert_eq!(uses, [("P.php", 4)]);
        let longer = "<?php\nBlade::directive('money', fn ($e) => <<<PHP\n    <?php\n        echo Money::format($e);\n    ?>\nPHP);\nBlade::directive('day', fn ($e) => '<?php echo ' .\n    'Day::format($e); ?>');\nLog::format(1);\n";
        std::fs::write(dir.path().join("P.php"), longer).unwrap();
        let uses = Templates::read(dir.path()).uses("format");
        assert_eq!(uses.iter().map(|u| u.line.line).collect::<Vec<_>>(), [4, 8]);
        let open = "<?php\nBlade::directive('strip', fn ($e) => str_replace('<?php', '', $e));\nDay::format(1);\n";
        std::fs::write(dir.path().join("P.php"), open).unwrap();
        assert!(Templates::read(dir.path()).uses("format").is_empty());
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
            // `one` is in a.py only.
            assert_eq!(trace::definitions(conn, "a.py::one").unwrap().len(), 1);
            assert!(trace::definitions(conn, "b.py::one").unwrap().is_empty());
            assert!(trace::callers(conn, "c.py::main").unwrap().is_empty());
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

    #[test]
    fn a_method_of_an_anonymous_class_is_found_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let class = "<?php\nreturn new class {\n    function up() { $this->parts(); }\n    function parts() {}\n};\n";
        std::fs::write(dir.path().join("one.php"), class).unwrap();
        let mut store = crate::graph::Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let conn = store.conn();
        assert_eq!(trace::definitions(conn, "one.php::parts").unwrap().len(), 1);
        for name in ["one.php::parts", "parts"] {
            let hits = trace::callers(conn, name).unwrap();
            assert_eq!(hits.len(), 1, "{name}");
            assert_eq!(hits[0].qname, "one.php::up");
        }
        assert!(
            trace::definitions(conn, "two.php::parts")
                .unwrap()
                .is_empty()
        );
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
    fn an_import_says_which_file_a_name_is_from() {
        let check =
            |defined: [&str; 2], name: &str, cases: &[(&str, &str, &str, Option<usize>)]| {
                for (file, text, call, meant) in cases {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join(file);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, text).unwrap();
                    std::fs::write(dir.path().join("go.mod"), "module x.org\n").unwrap();
                    let defined = defined.map(|file| Definition {
                        file: file.to_string(),
                        qname: name.to_string(),
                        method: name.contains('.'),
                    });
                    let call = Written {
                        plain: call.is_empty(),
                        receivers: vec![call.to_string()],
                    };
                    let mut files = Files::new(dir.path());
                    for (i, target) in defined.iter().enumerate() {
                        let found = files.means(file, &call, target, &defined);
                        assert_eq!(found, *meant == Some(i), "{text} in {file} for {target:?}");
                    }
                }
            };
        let two = ["shop/services.py", "blog/services.py"];
        let several = "from shop.services import (\n    other,\n    process,\n)";
        let both = "from shop.services import process\nimport blog.services";
        check(
            two,
            "process",
            &[
                ("t/a.py", "from shop.services import process", "", Some(0)),
                ("t/a.py", "from shop.services import process", "queue", None),
                ("t/a.py", several, "", Some(0)),
                ("t/a.py", "from shop.services import x as process", "", None),
                ("t/a.py", "from blog import services", "services", Some(1)),
                ("t/a.py", "from blog import services", "", None),
                ("t/a.py", "import blog.services as s", "s", Some(1)),
                ("t/a.py", "import blog.services", "blog.services", Some(1)),
                ("blog/a.py", "from .services import *", "", Some(1)),
                ("blog/t/a.py", "from ..services import process", "", Some(1)),
                ("t/a.py", "from shop.services import other", "", None),
                ("t/a.py", "from services import process", "", None),
                ("t/a.py", both, "", Some(0)),
                ("t/a.py", both, "blog.services", Some(1)),
                ("t/a.py", "process()", "", None),
                ("shop/a.py", "from services import process", "", Some(0)),
                (
                    "blog/t/a.py",
                    "from myshop.services import process",
                    "",
                    None,
                ),
                ("shop/services.py", "", "", Some(0)),
                ("shop/services.py", "", "queue", None),
            ],
        );
        let several = "import {\n  other,\n  process,\n} from '../blog/api.js';";
        let default = "import api, { other } from './shop/api'";
        check(
            ["web/shop/api.ts", "web/blog/api.ts"],
            "process",
            &[
                (
                    "web/shop/f.ts",
                    "import { process } from './api';",
                    "",
                    Some(0),
                ),
                ("web/shop/f.ts", several, "", Some(1)),
                (
                    "web/f.ts",
                    "import * as api from '@/blog/api'",
                    "api",
                    Some(1),
                ),
                (
                    "web/f.ts",
                    "const api = require('./shop/api')",
                    "api",
                    Some(0),
                ),
                (
                    "web/f.ts",
                    "const { process } = require('./shop/api')",
                    "",
                    Some(0),
                ),
                ("web/f.ts", default, "api", Some(0)),
                ("web/f.ts", default, "", None),
                ("web/f.ts", "import { other } from './shop/api'", "x", None),
            ],
        );
        check(
            ["shop/store/s.go", "blog/store/s.go"],
            "Open",
            &[
                (
                    "m.go",
                    "import (\n\t\"x.org/shop/store\"\n)",
                    "store",
                    Some(0),
                ),
                ("m.go", "import b \"x.org/blog/store\"", "b", Some(1)),
                ("m.go", "import \"x.org/blog/store\"", "file", None),
                ("blog/store/s_test.go", "package store", "", Some(1)),
                ("blog/store/s_test.go", "package store", "resp.Body", None),
                ("m.go", "import \"x.org/store\"", "store", None),
            ],
        );
        check(
            ["a/app/s.py", "b/src/app/s.py"],
            "run",
            &[
                ("a/t/x.py", "from app.s import run", "", Some(0)),
                ("b/t/x.py", "from app.s import run", "", Some(1)),
                ("t/x.py", "from app.s import run", "", None),
            ],
        );
        let mock = ["src/api.mock.ts", "src/user.service.ts"];
        check(
            mock,
            "save",
            &[
                ("src/a.ts", "import { save } from './api'", "", None),
                ("src/a.ts", "import { save } from './api.mock'", "", Some(0)),
                (
                    "src/a.ts",
                    "import { save } from './user.service'",
                    "",
                    Some(1),
                ),
            ],
        );
        // `@/api` is not every file whose path ends in it.
        let api = ["src/user/api.ts", "src/shop/api.ts"];
        check(
            api,
            "save",
            &[("t/a.ts", "import { save } from '@/api'", "", None)],
        );
        let api = ["src/api.ts", "src/shop/api.ts"];
        check(
            api,
            "save",
            &[("t/a.ts", "import { save } from '@/api'", "", Some(0))],
        );
        // A package from elsewhere, and a method.
        let json = ["app/json.py", "app/serial.py"];
        check(json, "dumps", &[("app/t.py", "import json", "json", None)]);
        let path = ["src/path.ts", "src/url.ts"];
        check(
            path,
            "join",
            &[("src/a.ts", "import { join } from 'path'", "", None)],
        );
        let http = ["http/a.go", "web/a.go"];
        check(
            http,
            "Get",
            &[("m.go", "import \"net/http\"", "http", None)],
        );
        let repo = ["shop/repo.py", "shop/cache.py"];
        check(
            repo,
            "Repo.get",
            &[("t.py", "from shop.repo import Repo", "Repo", None)],
        );
    }

    #[test]
    fn a_name_in_two_languages_leads_to_the_same_places_in_every_run() {
        use crate::graph::Store;
        let dir = tempfile::tempdir().unwrap();
        for (file, body) in [
            (
                "a.php",
                "<?php function render() {} function p() { render(); }",
            ),
            ("b.py", "def render():\n    pass\n"),
            ("c.py", "def render():\n    pass\n"),
            ("d.py", "def go():\n    render()\n"),
            ("e.php", "<?php function q() { render(); }"),
        ] {
            std::fs::write(dir.path().join(file), body).unwrap();
        }
        let calls = |store: &Store| -> Vec<(String, String)> {
            let sql = "SELECT s.qname, d.file FROM edges e JOIN nodes s ON s.id = e.src
                         JOIN nodes d ON d.id = e.dst
                        WHERE e.edge_type = 'CALLS' ORDER BY 1, 2";
            let mut stmt = store.conn().prepare(sql).unwrap();
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        let expected = [("go", "b.py"), ("p", "a.php"), ("q", "a.php")]
            .map(|(from, to)| (from.to_string(), to.to_string()));
        for _ in 0..8 {
            let mut store = Store::open_in_memory().unwrap();
            crate::index::index_project(dir.path(), &mut store).unwrap();
            assert_eq!(calls(&store), expected);
            for file in ["a.php", "b.py", "d.py", "e.php"] {
                crate::index::reindex_files(dir.path(), &[file.to_string()], &mut store).unwrap();
                assert_eq!(calls(&store), expected, "after {file}");
            }
        }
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
