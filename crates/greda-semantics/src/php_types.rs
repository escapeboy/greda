//! Which method a PHP call reaches, read from source alone.
//!
//! `$this->recorder->record()` names no class, so the structural graph can only say
//! "something calls a `record`". The class is almost always written down nearby: a
//! typed property or parameter, `new X`, `app(X::class)`, a return type, an Eloquent
//! relation. [`Project`] holds those declarations for a repository and
//! [`Project::calls`] follows them for every call in a file.
//!
//! A receiver whose type is not written down stays unresolved. It is never guessed.
//! Where only some of what a variable can hold is known, the call is marked as not
//! [`complete`](Call::complete), so that nobody takes the known part for all of it.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use greda_core::parse::{Language, QueryExtractor};
use rayon::prelude::*;
use tree_sitter::Node;

use crate::LaravelMaps;

/// Eloquent methods that take relation names as strings.
#[rustfmt::skip]
const NAMES_RELATIONS: &[&str] = &[
    "with", "without", "withOnly", "withCount", "withExists", "withSum", "withAvg", "withMin",
    "withMax", "withWhereHas", "has", "orHas", "doesntHave", "orDoesntHave", "whereHas",
    "orWhereHas", "whereDoesntHave", "orWhereDoesntHave", "whereRelation", "orWhereRelation",
    "load", "loadMissing", "loadCount", "loadExists", "loadSum", "relationLoaded",
];

const BUILDER: &str = "Illuminate\\Database\\Eloquent\\Builder";
const RELATIONS: &str = "Illuminate\\Database\\Eloquent\\Relations\\";
const COLLECTION: &str = "Illuminate\\Database\\Eloquent\\Collection";
const FACTORY: &str = "Illuminate\\Database\\Eloquent\\Factories\\Factory";
const LIVEWIRE_TEST: &str = "Livewire\\Features\\SupportTesting\\Testable";
const CARBON: &str = "Illuminate\\Support\\Carbon";
const TEST_CASE: &str = "Illuminate\\Foundation\\Testing\\TestCase";
const TEST_RESPONSE: &str = "Illuminate\\Testing\\TestResponse";
const APPLICATION: &str = "Illuminate\\Foundation\\Application";
const MODEL_BASES: &[&str] = &[
    "Illuminate\\Database\\Eloquent\\Model",
    "Illuminate\\Database\\Eloquent\\Relations\\Pivot",
    "Illuminate\\Foundation\\Auth\\User",
];
const CARBON_MAKERS: &[&str] = &[
    "now",
    "today",
    "parse",
    "make",
    "create",
    "tomorrow",
    "yesterday",
];
const RELATION_METHODS: &[&str] = &[
    "hasOne",
    "belongsTo",
    "morphOne",
    "hasOneThrough",
    "hasMany",
    "belongsToMany",
    "hasManyThrough",
    "morphMany",
    "morphToMany",
    "morphedByMany",
];
/// Eloquent's own, which a repository's builder or collection seldom replaces.
#[rustfmt::skip]
const QUERY_METHODS: &[&str] = &[
    "all", "count", "create", "delete", "each", "exists", "filter", "find", "findOrFail", "first",
    "firstOrCreate", "firstOrFail", "fresh", "get", "insert", "isEmpty", "isNotEmpty", "latest",
    "limit", "load", "map", "oldest", "orderBy", "paginate", "pluck", "query", "refresh", "save",
    "sum", "toArray", "update", "updateOrCreate", "where", "whereIn", "with",
];
const DISPATCH: &[&str] = &[
    "dispatch",
    "dispatchIf",
    "dispatchUnless",
    "dispatchSync",
    "dispatchNow",
    "dispatchAfterResponse",
    "event",
];
/// Stands for the class a method was called on, in a declared return type.
const STATIC: &str = "static";
/// More implementations than this say nothing about one call.
const MAX_IMPLEMENTATIONS: usize = 32;
/// Expressions nested deeper than this (generated code) are left unresolved.
const MAX_DEPTH: usize = 100;
/// Types nested deeper than this in a docblock are not read.
const MAX_TYPE_DEPTH: usize = 16;
/// Longer chains of `extends` are cut.
const MAX_ANCESTORS: usize = 500;
/// Passes over a file until what its bodies say about each other settles.
const MAX_PASSES: usize = 4;
/// Array items read for the type of its elements.
const MAX_ITEMS: usize = 64;
/// Among other types: it can also be something that is not written down.
const UNKNOWN: &str = "?";
/// A literal, which no method is called on.
const LITERAL: &str = "null";
/// In a scope: this point is not reached.
const DEAD: &str = "!";
const MODEL_EVENTS: &[&str] = &[
    "retrieved",
    "creating",
    "created",
    "updating",
    "updated",
    "saving",
    "saved",
    "deleting",
    "deleted",
    "restoring",
    "restored",
    "replicating",
    "trashed",
    "forceDeleting",
    "forceDeleted",
];

/// A class, with the class it holds where that matters: `Builder<Order>`,
/// `Collection<Order>`, `array<Order>`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Type {
    class: String,
    of: Option<String>,
    /// Not of a subclass.
    exact: bool,
}

impl Type {
    fn new(class: impl Into<String>) -> Self {
        Self {
            class: class.into(),
            of: None,
            exact: false,
        }
    }

    fn holding(class: impl Into<String>, of: &str) -> Self {
        Self {
            class: class.into(),
            of: Some(of.to_string()),
            exact: false,
        }
    }

    /// An object of this class and of no subclass: `new X`.
    fn exactly(self) -> Self {
        Self {
            exact: true,
            ..self
        }
    }

    fn is(&self, marker: &str) -> bool {
        self.class == marker
    }

    fn is_query(&self) -> bool {
        self.class == BUILDER || self.class.starts_with(RELATIONS)
    }

    fn is_list(&self) -> bool {
        self.class == "array"
            || self.class.ends_with("Collection")
            || self.class.ends_with("Paginator")
    }

    /// What iterating over a value of this type gives.
    fn element(&self) -> Option<Type> {
        (self.is_list() || self.is_query())
            .then(|| self.of.as_deref().map(Type::new))
            .flatten()
    }
}

type Types = Vec<Type>;
type Scope = HashMap<String, Types>;

fn add(into: &mut Types, from: Types) {
    for t in from {
        if !into.contains(&t) {
            into.push(t);
        }
    }
}

/// What a value can be that is one of `parts`. An empty part is an unknown one.
fn combine(parts: impl IntoIterator<Item = Types>) -> Types {
    let mut out = Vec::new();
    for part in parts {
        if part.is_empty() {
            add(&mut out, vec![Type::new(UNKNOWN)]);
        } else {
            add(&mut out, part);
        }
    }
    if out.iter().any(|t| !t.is(LITERAL)) {
        out.retain(|t| !t.is(LITERAL));
    }
    if out.iter().all(|t| t.is(UNKNOWN)) {
        out.clear();
    }
    out
}

/// What `f` gives for each type `on` can be.
fn each(on: &Types, f: impl Fn(&Type) -> Types) -> Types {
    let known = on.iter().filter(|t| !t.is(LITERAL));
    combine(known.map(|t| if t.is(UNKNOWN) { Vec::new() } else { f(t) }))
}

/// The state after one of `branches` ran from `before`. What a branch only learned by
/// testing (`instanceof`) holds afterwards if the others do not get here.
fn merge(before: &Scope, branches: Vec<Scope>, assigned: &[(String, Types)]) -> Scope {
    let mut live: Vec<Scope> = branches
        .into_iter()
        .filter(|b| !b.contains_key(DEAD))
        .collect();
    if live.len() < 2 {
        return live.pop().unwrap_or_else(|| {
            let mut dead = before.clone();
            dead.insert(DEAD.to_string(), Vec::new());
            dead
        });
    }
    let mut out = before.clone();
    let names: HashSet<&String> = assigned.iter().map(|(name, _)| name).collect();
    for name in names {
        // Not assigned in a branch and not before it either: null there.
        let values: Vec<&Types> = live.iter().filter_map(|b| b.get(name)).collect();
        if !values.is_empty() {
            let types = combine(values.into_iter().cloned());
            out.insert(name.clone(), types);
        }
    }
    out
}

/// `before`, where any of `assigned` may have happened.
fn perhaps(before: &Scope, assigned: &[(String, Types)]) -> Scope {
    let mut out = before.clone();
    for (name, types) in assigned {
        let types = match out.get(name) {
            Some(known) => combine([known.clone(), types.clone()]),
            None => types.clone(),
        };
        out.insert(name.clone(), types);
    }
    out
}

#[derive(Debug, Default)]
struct Method {
    returns: Types,
    is_abstract: bool,
    /// The declared type of the first parameter: the event, for a listener.
    first_param: Types,
    /// Positions of the parameters taken by reference.
    refs: Vec<usize>,
}

#[derive(Debug, Default)]
struct Class {
    is_enum: bool,
    /// Eloquent `casts()`: attribute → class. Kept only where the class is an enum.
    casts: Vec<(String, String)>,
    /// `extends`, then `implements`.
    parents: Vec<String>,
    traits: Vec<String>,
    /// `use A, B { B::run insteadof A; run as go; }`: name → (trait, method). The trait
    /// is empty where it is not named.
    adapted: BTreeMap<String, (String, String)>,
    methods: BTreeMap<String, Method>,
    props: BTreeMap<String, Types>,
    /// While reading: properties the constructor sets to a parameter.
    given: Vec<(String, Types)>,
    /// Properties without a type, known only from what the constructor puts there.
    guessed: BTreeSet<String>,
    /// Properties it assigns to through `$this`.
    writes: BTreeSet<String>,
}

/// The declarations of one repository.
#[derive(Debug, Default)]
pub struct Project {
    classes: BTreeMap<String, Class>,
    functions: BTreeMap<String, Method>,
    /// Lower case → as declared, for the classes.
    spelled: HashMap<String, String>,
    /// Name of a method or function → its parameters taken by reference.
    refs: HashMap<String, Vec<usize>>,
    /// Names of the methods of classes that extend something outside the repository.
    open: HashSet<String>,
    /// Properties assigned to through anything but `$this`.
    written: BTreeSet<String>,
    /// Classes that an anonymous class stands below.
    unnamed: BTreeSet<String>,
    /// `scopeActive`, for every query scope.
    scopes: HashSet<String>,
    /// The name of every Eloquent relation.
    relations: HashSet<String>,
    /// Method names by their lower case.
    methods: HashMap<String, BTreeSet<String>>,
    children: HashMap<String, Vec<String>>,
    /// Event class → the `handle` methods that take it.
    listeners: HashMap<String, Vec<String>>,
    /// The class of the signed-in user, if the repository has exactly one.
    user: Option<String>,
}

/// One call and the methods it reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub src: String,
    /// The name as written, for a call that is also in the structural graph under it.
    pub name: Option<String>,
    /// The class a static call names, as written.
    pub receiver: Option<String>,
    /// Empty: the receiver's type is not written down.
    pub targets: Vec<String>,
    /// Whether these are all the methods it can reach.
    pub complete: bool,
}

fn parse(src: &[u8]) -> Option<tree_sitter::Tree> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&Language::Php.grammar()).ok()?;
    parser.parse(src, None)
}

fn text<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

/// The namespace and the imports of a stretch of a file.
#[derive(Default, Clone)]
struct Names {
    namespace: String,
    /// Alias in lower case → full name.
    uses: HashMap<String, String>,
    functions: HashMap<String, String>,
    /// `T` of `@template T`, anywhere in the file: any class at all.
    templates: HashSet<String>,
    /// The class being read, for `self`.
    this: Option<String>,
}

impl Names {
    /// What holds from the start of the file to its first `namespace`.
    fn read(root: Node<'_>, src: &[u8]) -> Self {
        let mut names = Self {
            templates: templates(src),
            ..Self::default()
        };
        names.collect(root.named_child(0), src);
        names
    }

    /// What holds after `namespace X;` or inside `namespace X { }`.
    fn section(definition: Node<'_>, src: &[u8]) -> Self {
        let mut names = Self::default();
        if let Some(name) = definition.child_by_field_name("name") {
            names.namespace = text(name, src).to_string();
        }
        let first = match definition.child_by_field_name("body") {
            Some(body) => body.named_child(0),
            None => definition.next_named_sibling(),
        };
        names.templates = templates(src);
        names.collect(first, src);
        names
    }

    fn collect(&mut self, first: Option<Node<'_>>, src: &[u8]) {
        let Some(first) = first else { return };
        let mut cursor = first.parent().unwrap_or(first).walk();
        cursor.reset(first.parent().unwrap_or(first));
        for n in first
            .parent()
            .unwrap_or(first)
            .named_children(&mut cursor)
            .filter(|n| n.start_byte() >= first.start_byte())
        {
            match n.kind() {
                "namespace_definition" => return,
                "namespace_use_declaration" => self.import(text(n, src)),
                _ => {}
            }
        }
    }

    /// `use A\B, C\D as E;` and `use A\{B, C as D};`
    fn import(&mut self, statement: &str) {
        let statement = without_comments(statement);
        let body = statement.trim_start_matches("use").trim_end_matches(';');
        let (prefix, list) = match body.split_once('{') {
            Some((prefix, list)) => (prefix.trim(), list.trim_end().trim_end_matches('}')),
            None => ("", body),
        };
        let (kind, prefix) = match prefix.split_once(char::is_whitespace) {
            Some((kind, prefix)) => (Some(kind), prefix.trim()),
            None => (None, prefix),
        };
        // `use function A\{b, c};` and `use function A\b, A\c;` both cover the whole list.
        let kind = kind.or_else(|| {
            let first = body.split_whitespace().next();
            first.filter(|w| matches!(*w, "function" | "const"))
        });
        for item in list.split(',') {
            let mut words = item.split_whitespace().peekable();
            let kind = words
                .next_if(|w| matches!(*w, "function" | "const"))
                .or(kind);
            let Some(path) = words.next().filter(|_| kind != Some("const")) else {
                continue;
            };
            let full = format!("{prefix}{path}");
            let full = full.trim_start_matches('\\');
            let alias = match (words.next(), words.next()) {
                (Some(_), Some(alias)) => alias,
                _ => full.rsplit('\\').next().unwrap_or(full),
            };
            let into = match kind {
                Some("function") => &mut self.functions,
                _ => &mut self.uses,
            };
            into.insert(alias.to_ascii_lowercase(), full.to_string());
        }
    }

    fn in_namespace(&self, name: &str) -> String {
        match self.namespace.as_str() {
            "" => name.to_string(),
            ns => format!("{ns}\\{name}"),
        }
    }

    fn class(&self, written: &str) -> String {
        if let Some(absolute) = written.strip_prefix('\\') {
            return absolute.to_string();
        }
        let (head, tail) = match written.find('\\') {
            Some(i) => written.split_at(i),
            None => (written, ""),
        };
        match self.uses.get(&head.to_ascii_lowercase()) {
            Some(base) => format!("{base}{tail}"),
            None => self.in_namespace(written),
        }
    }

    /// A type as written in a declaration or a docblock.
    fn types(&self, written: &str) -> Types {
        self.types_at(written, 0)
    }

    fn types_at(&self, written: &str, depth: usize) -> Types {
        let mut out = Vec::new();
        if depth > MAX_TYPE_DEPTH {
            return out;
        }
        for part in split_top(written, &['|', '&']) {
            let part = part.trim().trim_start_matches('?');
            let part = part.trim_start_matches('(').trim_end_matches(')').trim();
            if let Some(item) = part.strip_suffix("[]") {
                for t in self.types_at(item, depth + 1) {
                    add(&mut out, vec![Type::holding("array", &t.class)]);
                }
                continue;
            }
            if matches!(part, "mixed" | "object") || self.templates.contains(part) {
                add(&mut out, vec![Type::new(UNKNOWN)]);
                continue;
            }
            let (base, args) = match part.split_once('<') {
                Some((base, args)) => (base.trim(), args.trim_end_matches('>')),
                None => (part, ""),
            };
            let class = match base {
                "self" => self.this.clone().unwrap_or_else(|| STATIC.to_string()),
                "static" | "$this" => STATIC.to_string(),
                "array" | "list" | "iterable" | "non-empty-array" | "non-empty-list" => {
                    "array".to_string()
                }
                _ if is_builtin(base) || !is_name(base) => continue,
                _ => self.class(base),
            };
            // `HasMany<Order, $this>` names the related model first; `Collection<int, Order>`
            // names the element last.
            let args = split_top(args, &[',']);
            let held = if class.starts_with(RELATIONS) {
                args.first()
            } else {
                args.last()
            };
            let held = held.map(|a| self.types_at(a, depth + 1));
            if let Some(held) = held.filter(|h| !h.is_empty()) {
                for t in held {
                    add(&mut out, vec![Type::holding(&class, &t.class)]);
                }
                continue;
            }
            if class == "array" {
                continue;
            }
            let of = None;
            let exact = false;
            add(&mut out, vec![Type { class, of, exact }]);
        }
        out
    }
}

fn templates(src: &[u8]) -> HashSet<String> {
    let src = String::from_utf8_lossy(src);
    src.match_indices("@template")
        .chain(src.match_indices("-template"))
        .filter_map(|(at, _)| {
            let line = src[at..].lines().next()?;
            line.split_whitespace().nth(1).map(str::to_string)
        })
        .collect()
}

pub(crate) fn without_comments(statement: &str) -> String {
    let mut out = String::new();
    let mut rest = statement;
    while let Some(at) = rest.find(['/', '#']) {
        out.push_str(&rest[..at]);
        let end = if rest[at..].starts_with("/*") {
            rest[at..].find("*/").map(|e| e + 2)
        } else {
            rest[at..].find('\n')
        };
        rest = &rest[at + end.unwrap_or(rest.len() - at)..];
        out.push(' ');
    }
    out + rest
}

fn split_top<'a>(s: &'a str, separators: &[char]) -> Vec<&'a str> {
    let (mut depth, mut from, mut out) = (0i32, 0, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '<' | '(' | '{' => depth += 1,
            '>' | ')' | '}' => depth -= 1,
            c if depth == 0 && separators.contains(&c) => {
                out.push(&s[from..i]);
                from = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[from..]);
    out.retain(|p| !p.trim().is_empty());
    out
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '\\')
        && !s.starts_with(|c: char| c.is_ascii_digit())
}

fn is_builtin(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "int"
            | "integer"
            | "float"
            | "string"
            | "bool"
            | "boolean"
            | "null"
            | "void"
            | "never"
            | "mixed"
            | "object"
            | "callable"
            | "resource"
            | "true"
            | "false"
            | "scalar"
    )
}

/// The types after `tag` in a docblock: `(type, rest of the line)` for each.
fn doc_tags<'a>(doc: &'a str, tag: &str) -> Vec<(&'a str, &'a str)> {
    doc.lines()
        .filter_map(|line| {
            let line = line.trim().trim_start_matches(['/', '*', ' ', '\t']);
            let rest = line.strip_prefix(tag)?;
            let rest = rest.strip_prefix([' ', '\t'])?.trim_start();
            let mut depth = 0i32;
            let end = rest
                .char_indices()
                .find(|&(_, c)| {
                    match c {
                        '<' | '(' | '{' => depth += 1,
                        '>' | ')' | '}' => depth -= 1,
                        _ => {}
                    }
                    depth == 0 && c.is_whitespace()
                })
                .map_or(rest.len(), |(i, _)| i);
            Some((
                rest[..end].trim_end_matches("*/"),
                rest[end..].trim().trim_end_matches("*/").trim_end(),
            ))
        })
        .collect()
}

fn docblock<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.prev_named_sibling()
        .filter(|n| n.kind() == "comment")
        .map(|n| text(n, src))
        .filter(|t| t.starts_with("/**"))
        .unwrap_or("")
}

/// The declared type and the documented one, which says more when it is there.
fn declared(names: &Names, node: Option<Node<'_>>, documented: Option<&str>, src: &[u8]) -> Types {
    // `mixed` or `object` alone says no more than no type at all.
    let telling = |types: Types| {
        let known = types.iter().any(|t| !t.is(UNKNOWN));
        if known { types } else { Vec::new() }
    };
    let from_doc = telling(documented.map(|d| names.types(d)).unwrap_or_default());
    if from_doc.is_empty() {
        telling(node.map(|n| names.types(text(n, src))).unwrap_or_default())
    } else {
        from_doc
    }
}

fn param_types(
    names: &Names,
    params: Option<Node<'_>>,
    doc: &str,
    src: &[u8],
) -> Vec<(String, Types)> {
    let documented = doc_tags(doc, "@param");
    params
        .map(children)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| {
            let name = text(p.child_by_field_name("name")?, src);
            let doc = documented
                .iter()
                .find(|(_, rest)| rest.split_whitespace().next() == Some(name))
                .map(|(t, _)| *t);
            Some((
                name.to_string(),
                declared(names, p.child_by_field_name("type"), doc, src),
            ))
        })
        .collect()
}

fn capitalised(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn is_class_like(kind: &str) -> bool {
    matches!(
        kind,
        "class_declaration" | "interface_declaration" | "trait_declaration" | "enum_declaration"
    )
}

impl Project {
    /// Read the declarations of `files` (contents). Of two classes with one name, the
    /// first counts.
    pub fn read(files: &[Vec<u8>]) -> Self {
        let parts: Vec<Self> = files.par_iter().map(|src| Self::of_file(src)).collect();
        let mut project = Self::default();
        for part in parts {
            for (name, class) in part.classes {
                project.classes.entry(name).or_insert(class);
            }
            project.written.extend(part.written);
            project.unnamed.extend(part.unnamed);
            for (name, function) in part.functions {
                project.functions.entry(name).or_insert(function);
            }
        }
        project.link();
        project
    }

    fn of_file(src: &[u8]) -> Self {
        let mut project = Self::default();
        if let Some(tree) = parse(src) {
            let names = Names::read(tree.root_node(), src);
            project.declarations(tree.root_node(), &names, src, 0);
            let source = String::from_utf8_lossy(src);
            project.written = writes(&source, "->");
            if source.contains("new class") || source.contains("new readonly class") {
                project.anonymous(tree.root_node(), names, src, 0);
            }
        }
        project
    }

    /// A hash of what other files can see of `src`.
    pub fn shape(src: &[u8]) -> u64 {
        let project = Self::of_file(src);
        let mut hash = std::hash::DefaultHasher::new();
        format!(
            "{:?}{:?}{:?}{:?}",
            project.classes, project.functions, project.written, project.unnamed
        )
        .hash(&mut hash);
        hash.finish()
    }

    fn link(&mut self) {
        self.spelled = self
            .classes
            .keys()
            .map(|name| (name.to_ascii_lowercase(), name.clone()))
            .collect();
        let mut classes = std::mem::take(&mut self.classes);
        let known: HashSet<String> = classes.keys().cloned().collect();
        for class in classes.values_mut() {
            for name in class.parents.iter_mut().chain(&mut class.traits) {
                if !known.contains(name) {
                    self.respell(name);
                }
            }
        }
        self.classes = classes;
        let methods = self
            .classes
            .values()
            .flat_map(|c| &c.methods)
            .chain(&self.functions);
        for (name, m) in methods.filter(|(_, m)| !m.refs.is_empty()) {
            let local = name.rsplit('\\').next().unwrap_or(name);
            self.refs
                .entry(local.to_string())
                .or_default()
                .extend(&m.refs);
        }
        let methods = self.classes.values().flat_map(|c| &c.methods);
        for (name, method) in methods {
            if method
                .returns
                .iter()
                .any(|t| t.class.starts_with(RELATIONS))
            {
                self.relations.insert(name.clone());
            }
            if name.starts_with("scope") {
                self.scopes.insert(name.clone());
            }
            let spellings = self.methods.entry(name.to_lowercase()).or_default();
            spellings.insert(name.clone());
        }
        let mut users = Vec::new();
        for (name, class) in &self.classes {
            for parent in class.parents.iter().chain(&class.traits) {
                self.children
                    .entry(parent.clone())
                    .or_default()
                    .push(name.clone());
            }
            if class
                .parents
                .iter()
                .any(|p| p == "Illuminate\\Foundation\\Auth\\User")
            {
                users.push(name.clone());
            }
            if name.contains("\\Listeners\\")
                && let Some(handle) = class.methods.get("handle")
            {
                for event in &handle.first_param {
                    self.listeners
                        .entry(event.class.clone())
                        .or_default()
                        .push(format!("{name}::handle"));
                }
            }
        }
        let enums: HashSet<String> = self
            .classes
            .iter()
            .filter(|(_, c)| c.is_enum)
            .map(|(name, _)| name.clone())
            .collect();
        for class in self.classes.values_mut() {
            for (attribute, cast) in std::mem::take(&mut class.casts) {
                if enums.contains(&cast) {
                    class
                        .props
                        .entry(attribute)
                        .or_insert_with(|| vec![Type::new(cast)]);
                }
            }
        }
        self.children.values_mut().for_each(|c| c.sort());
        let mut above: Vec<String> = std::mem::take(&mut self.unnamed).into_iter().collect();
        while let Some(mut name) = above.pop() {
            self.respell(&mut name);
            if self.unnamed.insert(name.clone())
                && let Some(c) = self.classes.get(&name)
            {
                above.extend(c.parents.iter().chain(&c.traits).cloned());
            }
        }
        // Everything below a class that is not in the repository.
        let mut below: Vec<&String> = self
            .children
            .iter()
            .filter(|(parent, _)| !self.classes.contains_key(*parent))
            .flat_map(|(_, children)| children)
            .collect();
        let mut seen = HashSet::new();
        let mut open = HashSet::new();
        while let Some(name) = below.pop() {
            if seen.insert(name) {
                open.extend(self.classes[name].methods.keys().cloned());
                below.extend(self.children.get(name).into_iter().flatten());
            }
        }
        self.open = open;
        self.listeners.values_mut().for_each(|l| l.sort());
        if let [only] = users.as_slice() {
            self.user = Some(only.clone());
        }
    }

    /// What the anonymous classes under `node` extend and implement.
    fn anonymous(&mut self, node: Node<'_>, mut names: Names, src: &[u8], depth: usize) -> Names {
        if depth > MAX_DEPTH {
            return names;
        }
        for n in children(node) {
            match n.kind() {
                "namespace_definition" => names = Names::section(n, src),
                "anonymous_class" => {
                    for clause in ["base_clause", "class_interface_clause"] {
                        for parent in child(n, clause).map(children).unwrap_or_default() {
                            self.unnamed.insert(names.class(text(parent, src)));
                        }
                    }
                }
                _ => {}
            }
            names = self.anonymous(n, names, src, depth + 1);
        }
        names
    }

    /// The names `src` declares: classes and functions.
    pub fn declared_in(src: &[u8]) -> Vec<String> {
        let project = Self::of_file(src);
        project
            .classes
            .into_keys()
            .chain(project.functions.into_keys())
            .collect()
    }

    /// PHP does not mind the case of a class name.
    fn respell(&self, name: &mut String) {
        if let Some(declared) = self.spelled.get(&name.to_ascii_lowercase()) {
            name.clone_from(declared);
        }
    }

    fn respelled(&self, mut types: Types) -> Types {
        for t in &mut types {
            for name in std::iter::once(&mut t.class).chain(&mut t.of) {
                if !self.classes.contains_key(name) {
                    self.respell(name);
                }
            }
        }
        types
    }

    fn declarations(&mut self, node: Node<'_>, names: &Names, src: &[u8], depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let mut section = None;
        for n in children(node) {
            let names = section.as_ref().unwrap_or(names);
            if n.kind() == "namespace_definition" {
                let inner = Names::section(n, src);
                if n.child_by_field_name("body").is_some() {
                    self.declarations(n, &inner, src, depth + 1);
                } else {
                    section = Some(inner);
                }
            } else if n.kind() == "function_definition" {
                if let Some(name) = n.child_by_field_name("name") {
                    let doc = doc_tags(docblock(n, src), "@return");
                    let returns = declared(
                        names,
                        n.child_by_field_name("return_type"),
                        doc.first().map(|d| d.0),
                        src,
                    );
                    self.functions
                        .entry(names.in_namespace(text(name, src)))
                        .or_insert(Method {
                            returns,
                            refs: references(n.child_by_field_name("parameters")),
                            ..Method::default()
                        });
                }
            } else if is_class_like(n.kind()) {
                if let Some(name) = n.child_by_field_name("name") {
                    let class = read_class(n, names, src);
                    self.classes
                        .entry(names.in_namespace(text(name, src)))
                        .or_insert(class);
                }
            } else {
                self.declarations(n, names, src, depth + 1);
            }
        }
    }

    /// Whether `target` (`Class::method`) is declared in the repository.
    pub fn declares(&self, target: &str) -> bool {
        match target.split_once("::") {
            Some((class, method)) => self
                .classes
                .get(class)
                .is_some_and(|c| c.methods.contains_key(method)),
            None => self.functions.contains_key(target),
        }
    }

    /// PHP does not mind the case of a method name: `written` as the code declares it.
    fn method_name<'s>(&'s self, written: &'s str) -> &'s str {
        match self.methods.get(&written.to_lowercase()) {
            Some(all) if !all.contains(written) => all.first().map_or(written, String::as_str),
            _ => written,
        }
    }

    /// The method `name` of `class`, and the class that declares it.
    fn method(&self, class: &str, name: &str) -> Option<(String, &Method)> {
        self.find(class, &mut HashSet::new(), &|declaring, c| {
            let own = c.methods.get(name).map(|m| (declaring.to_string(), m));
            own.or_else(|| {
                let (of, method) = c.adapted.get(name)?;
                let m = self.classes.get(of)?.methods.get(method)?;
                (method == name).then(|| (of.clone(), m))
            })
        })
    }

    /// The trait method that `class` has under another name: `use T { run as go; }`.
    fn aliased(&self, class: &str, name: &str) -> Option<String> {
        self.find(class, &mut HashSet::new(), &|_, c| {
            let (of, method) = c.adapted.get(name).filter(|(_, m)| m != name)?;
            let mut traits = c.traits.iter().filter(|t| of.is_empty() || *t == of);
            traits
                .find_map(|t| self.method(t, method))
                .map(|(declaring, _)| format!("{declaring}::{method}"))
        })
    }

    fn property(&self, class: &str, name: &str) -> Option<&Types> {
        self.find(class, &mut HashSet::new(), &|_, c| c.props.get(name))
    }

    /// `get` on `class`, then its traits, then its parents.
    fn find<'a, T>(
        &'a self,
        class: &str,
        seen: &mut HashSet<String>,
        get: &dyn Fn(&str, &'a Class) -> Option<T>,
    ) -> Option<T> {
        if seen.len() > MAX_ANCESTORS || !seen.insert(class.to_string()) {
            return None;
        }
        let c = self.classes.get(class)?;
        get(class, c).or_else(|| {
            c.traits
                .iter()
                .chain(&c.parents)
                .find_map(|p| self.find(p, seen, get))
        })
    }

    /// The nearest ancestor of `class` that is not in the repository.
    fn outside(&self, class: &str) -> Option<String> {
        let mut queue = std::collections::VecDeque::from([class.to_string()]);
        let mut seen = HashSet::new();
        while let Some(name) = queue.pop_front() {
            if seen.len() > MAX_ANCESTORS {
                return None;
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            match self.classes.get(&name) {
                None => return Some(name),
                // `extends` comes first in `parents`.
                Some(c) => queue.extend(c.parents.iter().chain(&c.traits).cloned()),
            }
        }
        None
    }

    fn extends(&self, class: &str, bases: &[&str]) -> bool {
        let mut seen = HashSet::new();
        let mut at = class.to_string();
        while seen.len() <= MAX_ANCESTORS && seen.insert(at.clone()) {
            if bases.contains(&at.as_str()) {
                return true;
            }
            let Some(parent) = self.classes.get(&at).and_then(|c| c.parents.first()) else {
                return false;
            };
            at = parent.clone();
        }
        false
    }

    fn is_relation(&self, class: &str, method: &str) -> bool {
        self.method(class, method)
            .is_some_and(|(_, m)| m.returns.iter().any(|t| t.class.starts_with(RELATIONS)))
    }

    fn is_enum(&self, class: &str) -> bool {
        self.classes.get(class).is_some_and(|c| c.is_enum)
    }

    fn is_model(&self, class: &str) -> bool {
        self.extends(class, MODEL_BASES)
    }

    /// Whether an object of `class` is also a `base`.
    fn is_a(&self, class: &str, base: &str) -> bool {
        class == base
            || self
                .find(class, &mut HashSet::new(), &|_, c| {
                    c.parents.iter().any(|p| p == base).then_some(())
                })
                .is_some()
    }

    /// The methods that a call to `method` of `class` runs on objects of the classes
    /// below it. `None`: too many to say.
    fn implementations(&self, class: &str, method: &str) -> Option<Vec<String>> {
        let mut out = BTreeSet::new();
        let mut queue = vec![class];
        let mut seen = HashSet::new();
        while let Some(at) = queue.pop() {
            for child in self.children.get(at).into_iter().flatten() {
                if !seen.insert(child.as_str()) {
                    continue;
                }
                queue.push(child);
                if let Some((declaring, m)) = self.method(child, method)
                    && !m.is_abstract
                {
                    out.insert(format!("{declaring}::{method}"));
                    if out.len() > MAX_IMPLEMENTATIONS {
                        return None;
                    }
                }
            }
        }
        Some(out.into_iter().collect())
    }

    /// Whether code outside `class` can assign to its property.
    fn set_elsewhere(&self, class: &str, prop: &str) -> bool {
        // A subclass or a user of the trait can set it in ways that are not worth listing.
        self.written.contains(prop)
            || self.children.contains_key(class)
            || self
                .find(class, &mut HashSet::new(), &|name, c| {
                    (name != class && c.writes.contains(prop)).then_some(())
                })
                .is_some()
    }

    fn has_scope(&self, scope: &str) -> bool {
        self.scopes.contains(scope)
    }

    /// Every call in `src`, with what it reaches.
    pub fn calls(
        &self,
        src: &[u8],
        file: &str,
        extractor: &QueryExtractor,
        maps: &LaravelMaps,
    ) -> Vec<Call> {
        let Some(tree) = parse(src) else {
            return Vec::new();
        };
        let mut reader = Reader {
            project: self,
            maps,
            names: Names::read(tree.root_node(), src),
            src,
            file,
            class: None,
            named: None,
            enclosing: file.to_string(),
            unnamed: HashSet::new(),
            sites: HashMap::new(),
            extra: Vec::new(),
            depth: 0,
            in_closure: false,
            learned: Learned::default(),
            learning: Learned::default(),
            assigned: Vec::new(),
            jumps: Vec::new(),
            settling: false,
        };
        // A helper is often written below its first use.
        for _ in 0..MAX_PASSES {
            reader.names = Names::read(tree.root_node(), src);
            reader.sites.clear();
            reader.extra.clear();
            reader.walk(tree.root_node(), &mut Scope::new());
            let learned = std::mem::take(&mut reader.learning);
            if learned == reader.learned {
                break;
            }
            reader.learned = learned;
        }
        let Reader { sites, extra, .. } = reader;

        let mut out: Vec<Call> = extractor
            .call_sites(&tree, src, file)
            .into_iter()
            .map(|cs| {
                let (targets, complete) =
                    sites.get(&(cs.line, cs.col)).cloned().unwrap_or_default();
                Call {
                    complete: complete && !targets.is_empty(),
                    targets,
                    src: cs.enclosing_qname,
                    name: Some(cs.name),
                    receiver: cs.receiver,
                }
            })
            .collect();
        out.extend(extra.into_iter().map(|(src, target, complete)| Call {
            src,
            name: None,
            receiver: None,
            targets: vec![target],
            complete,
        }));
        out
    }
}

fn read_class(node: Node<'_>, names: &Names, src: &[u8]) -> Class {
    let mut class = Class {
        is_enum: node.kind() == "enum_declaration",
        writes: writes(text(node, src), "$this->"),
        ..Class::default()
    };
    // In a trait `self` is the class that uses it.
    let this = node
        .child_by_field_name("name")
        .filter(|_| node.kind() != "trait_declaration")
        .map(|n| names.in_namespace(text(n, src)));
    let names = &Names {
        this,
        ..names.clone()
    };
    for clause in ["base_clause", "class_interface_clause"] {
        for n in child(node, clause).map(children).unwrap_or_default() {
            class.parents.push(names.class(text(n, src)));
        }
    }
    let doc = docblock(node, src);
    for tag in ["@property", "@property-read"] {
        for (written, rest) in doc_tags(doc, tag) {
            if let Some(name) = rest.split_whitespace().next() {
                class.props.insert(
                    name.trim_start_matches('$').to_string(),
                    names.types(written),
                );
            }
        }
    }
    let members = node
        .child_by_field_name("body")
        .map(children)
        .unwrap_or_default();
    for m in members {
        match m.kind() {
            "use_declaration" => {
                for n in children(m) {
                    if matches!(n.kind(), "name" | "qualified_name") {
                        class.traits.push(names.class(text(n, src)));
                    } else if n.kind() == "use_list" {
                        read_adaptations(&mut class, n, names, src);
                    }
                }
            }
            "property_declaration" => {
                let doc = doc_tags(docblock(m, src), "@var");
                let types = declared(
                    names,
                    m.child_by_field_name("type"),
                    doc.first().map(|d| d.0),
                    src,
                );
                for element in children(m) {
                    if let Some(name) = element
                        .child_by_field_name("name")
                        .filter(|_| element.kind() == "property_element")
                    {
                        let name = text(name, src).trim_start_matches('$').to_string();
                        if name == "casts" {
                            read_casts(&mut class, element, names, src, 0);
                        }
                        class.props.entry(name).or_insert_with(|| types.clone());
                    }
                }
            }
            "method_declaration" => read_method(&mut class, m, names, src),
            _ => {}
        }
    }
    for (prop, types) in std::mem::take(&mut class.given) {
        let slot = class.props.entry(prop.clone()).or_default();
        if slot.is_empty() {
            // Another method may put something else there.
            *slot = if assignments(text(node, src), &prop) > 1 {
                combine([types, Vec::new()])
            } else {
                types
            };
            class.guessed.insert(prop);
        }
    }
    class
}

/// The properties `body` assigns to after `object`, which ends in `->`.
fn writes(body: &str, object: &str) -> BTreeSet<String> {
    body.match_indices(object)
        .filter(|(at, _)| object != "->" || !body[..*at].ends_with("$this"))
        .filter_map(|(at, _)| {
            let rest = &body[at + object.len()..];
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_')?;
            let (name, rest) = rest.split_at(end);
            (!name.is_empty() && is_assigned(rest)).then(|| name.to_string())
        })
        .collect()
}

fn is_assigned(rest: &str) -> bool {
    let rest = rest.trim_start();
    // `$this->all[] = new B`, `$this->all[$key] = new B`.
    let rest = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((_, rest)) => rest.trim_start(),
        None => rest,
    };
    let rest = rest.strip_prefix("??").unwrap_or(rest);
    rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=>")
}

/// How often `$this->prop` is assigned to in `body`.
fn assignments(body: &str, prop: &str) -> usize {
    body.match_indices(&format!("$this->{prop}"))
        .filter(|(at, found)| is_assigned(&body[at + found.len()..]))
        .count()
}

/// `{ B::run insteadof A; run as protected go; }`
fn read_adaptations(class: &mut Class, list: Node<'_>, names: &Names, src: &[u8]) {
    for clause in children(list) {
        let parts = children(clause);
        let Some(first) = parts.first() else { continue };
        let (of, method) = match text(*first, src).split_once("::") {
            Some((of, method)) => (names.class(of), method),
            None => (String::new(), text(*first, src)),
        };
        let name = if clause.kind() == "use_as_clause" {
            let alias = parts.last().filter(|n| n.kind() == "name");
            alias.filter(|_| parts.len() > 1).map(|n| text(*n, src))
        } else {
            Some(method)
        };
        if let Some(name) = name {
            class
                .adapted
                .insert(name.to_string(), (of, method.to_string()));
        }
    }
}

fn references(params: Option<Node<'_>>) -> Vec<usize> {
    let params = params.map(children).unwrap_or_default();
    params
        .iter()
        .filter(|p| p.kind() != "comment")
        .enumerate()
        .filter(|(_, p)| {
            p.child_by_field_name("reference_modifier").is_some()
                || p.child_by_field_name("name")
                    .is_some_and(|n| n.kind() == "by_ref")
        })
        .map(|(i, _)| i)
        .collect()
}

fn read_method(class: &mut Class, node: Node<'_>, names: &Names, src: &[u8]) {
    let Some(name) = node.child_by_field_name("name").map(|n| text(n, src)) else {
        return;
    };
    let doc = docblock(node, src);
    let params = node.child_by_field_name("parameters");
    let types = param_types(names, params, doc, src);
    let body = node.child_by_field_name("body");
    if name == "__construct" {
        for p in params.map(children).unwrap_or_default() {
            if p.kind() == "property_promotion_parameter"
                && let Some(n) = p.child_by_field_name("name")
            {
                let written = text(n, src);
                let found = types.iter().find(|(n, _)| n == written);
                class.props.insert(
                    written.trim_start_matches('$').to_string(),
                    found.map(|f| f.1.clone()).unwrap_or_default(),
                );
            }
        }
        // `$this->mailer = $mailer;` for a property without a type of its own.
        for statement in body.map(children).unwrap_or_default() {
            let Some((left, right)) = child(statement, "assignment_expression").and_then(|a| {
                Some((
                    a.child_by_field_name("left")?,
                    a.child_by_field_name("right")?,
                ))
            }) else {
                continue;
            };
            if let Some(prop) = text(left, src).strip_prefix("$this->")
                && let Some((_, given)) = types.iter().find(|(n, _)| n == text(right, src))
            {
                class.given.push((prop.to_string(), given.clone()));
            }
        }
    }
    if name == "casts"
        && let Some(body) = body
    {
        read_casts(class, body, names, src, 0);
    }
    let returned = doc_tags(doc, "@return");
    let mut returns = declared(
        names,
        node.child_by_field_name("return_type"),
        returned.first().map(|d| d.0),
        src,
    );
    if returns.iter().all(|t| t.of.is_none())
        && let Some(relation) = body.and_then(|b| relation(b, names, src, 0))
    {
        returns = vec![relation];
    }
    class.methods.insert(
        name.to_string(),
        Method {
            returns,
            is_abstract: body.is_none(),
            first_param: types.into_iter().next().map(|p| p.1).unwrap_or_default(),
            refs: references(params),
        },
    );
}

/// `'status' => Status::class` and `'due_at' => 'datetime'` in an array of casts.
fn read_casts(class: &mut Class, node: Node<'_>, names: &Names, src: &[u8], depth: usize) {
    if depth > 8 {
        return;
    }
    for n in children(node) {
        if n.kind() == "array_element_initializer"
            && let [key, value] = children(n).as_slice()
            && let Some(key) = string_literal(*key, src)
        {
            if let Some(cast) = class_constant(*value, src) {
                class.casts.push((key.to_string(), names.class(cast)));
            } else if text(*value, src).contains("date") {
                class
                    .props
                    .entry(key.to_string())
                    .or_insert_with(|| vec![Type::new(CARBON)]);
            }
        } else {
            read_casts(class, n, names, src, depth + 1);
        }
    }
}

/// The relation in `return $this->hasMany(Order::class)…`.
fn relation(node: Node<'_>, names: &Names, src: &[u8], depth: usize) -> Option<Type> {
    if depth > 24 {
        return None;
    }
    if node.kind() == "member_call_expression"
        && let Some(name) = node.child_by_field_name("name").map(|n| text(n, src))
        && RELATION_METHODS.contains(&name)
        && node.child_by_field_name("object").map(|o| text(o, src)) == Some("$this")
        && let Some(related) = arguments(node)
            .first()
            .and_then(|a| class_constant(*a, src))
    {
        let kind = capitalised(name);
        let kind = kind.replace("MorphedByMany", "MorphToMany");
        let related = match related {
            "self" | "static" => STATIC.to_string(),
            _ => names.class(related),
        };
        return Some(Type::holding(format!("{RELATIONS}{kind}"), &related));
    }
    children(node)
        .into_iter()
        .find_map(|c| relation(c, names, src, depth + 1))
}

/// The items of an array without keys.
fn elements(node: Node<'_>) -> Vec<Node<'_>> {
    if node.kind() != "array_creation_expression" {
        return Vec::new();
    }
    children(node)
        .into_iter()
        .filter(|i| i.named_child_count() == 1)
        .filter_map(|i| i.named_child(0))
        .collect()
}

/// Argument expressions of a call.
fn arguments(call: Node<'_>) -> Vec<Node<'_>> {
    call.child_by_field_name("arguments")
        .or_else(|| child(call, "arguments"))
        .map(children)
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a.kind() == "argument")
        // A named argument's name comes first.
        .filter_map(|a| children(a).into_iter().last())
        .collect()
}

/// `Order` in `Order::class`.
fn class_constant<'a>(node: Node<'_>, src: &'a [u8]) -> Option<&'a str> {
    (node.kind() == "class_constant_access_expression")
        .then(|| text(node, src).strip_suffix("::class"))
        .flatten()
        .filter(|c| is_name(c))
}

fn string_literal<'a>(node: Node<'_>, src: &'a [u8]) -> Option<&'a str> {
    matches!(node.kind(), "string" | "encapsed_string")
        .then(|| text(node, src).trim_matches(['\'', '"']))
        .filter(|s| is_name(s))
}

/// What the bodies in a file say that its declarations do not.
#[derive(Default, PartialEq)]
struct Learned {
    /// Method → what its undeclared `return` gives.
    returns: HashMap<String, Types>,
    /// Method → the parts of `return [$owner, $event];`.
    tuples: HashMap<String, Vec<Types>>,
    /// Methods that return something else too.
    untupled: HashSet<String>,
    /// (class, or file in a Pest test; property) → what is assigned to it.
    props: HashMap<(String, String), Types>,
}

/// The key that marks a variable taken by reference.
fn shared(variable: &str) -> String {
    format!("&{variable}")
}

/// Follows the types through one file.
struct Reader<'a> {
    project: &'a Project,
    maps: &'a LaravelMaps,
    names: Names,
    src: &'a [u8],
    file: &'a str,
    /// The class of `$this`.
    class: Option<String>,
    /// The class that methods are named after; an anonymous class has none.
    named: Option<String>,
    enclosing: String,
    /// Methods of the anonymous class being read; they are named after the file.
    unnamed: HashSet<String>,
    /// (line, column) of the called name → methods reached, and whether that is all.
    sites: HashMap<(u32, u32), (Vec<String>, bool)>,
    /// Calls that are not written as one: `new X`, `[X::class, 'm']`, a dispatched job.
    /// `false`: a method that is only so named.
    extra: Vec<(String, String, bool)>,
    depth: usize,
    in_closure: bool,
    /// From the last pass, and from this one.
    learned: Learned,
    learning: Learned,
    /// Every assignment so far in this function.
    assigned: Vec<(String, Types)>,
    /// The states at each `break` and `continue` of the loop being read, with how many
    /// loops each leaves.
    jumps: Vec<(usize, Scope)>,
    /// Reading a loop only for what it assigns.
    settling: bool,
}

impl Reader<'_> {
    fn walk_children(&mut self, node: Node<'_>, scope: &mut Scope) {
        for n in children(node) {
            self.walk(n, scope);
        }
    }

    fn walk(&mut self, node: Node<'_>, scope: &mut Scope) {
        if self.depth > MAX_DEPTH {
            return;
        }
        self.depth += 1;
        self.visit(node, scope);
        self.depth -= 1;
    }

    fn visit(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        match node.kind() {
            "namespace_definition" => {
                let section = Names::section(node, self.src);
                let outer = std::mem::replace(&mut self.names, section);
                if let Some(body) = field("body") {
                    self.walk(body, scope);
                    self.names = outer;
                }
            }
            "comment" => {
                for (written, rest) in doc_tags(text(node, self.src), "@var") {
                    if let Some(var) = rest
                        .split_whitespace()
                        .next()
                        .filter(|v| v.starts_with('$'))
                    {
                        let types = self.here(self.names.types(written));
                        self.assign(scope, var, types);
                    }
                }
            }
            kind if is_class_like(kind) => {
                let Some(name) = field("name") else { return };
                let class = self.names.in_namespace(text(name, self.src));
                let outer = self.named.replace(class.clone());
                let unnamed = std::mem::take(&mut self.unnamed);
                self.inside(Some(class.clone()), class, |r| {
                    r.signature(node);
                    if let Some(body) = node.child_by_field_name("body") {
                        r.walk_children(body, &mut Scope::new());
                    }
                });
                self.named = outer;
                self.unnamed = unnamed;
            }
            "anonymous_class" => {
                if let Some(args) = child(node, "arguments") {
                    self.walk(args, scope);
                }
                // It has no name to look members up by; what it extends is the best answer.
                let parent = child(node, "base_clause")
                    .and_then(|b| b.named_child(0))
                    .map(|n| self.names.class(text(n, self.src)));
                let body = node.child_by_field_name("body");
                let methods = body
                    .filter(|_| self.named.is_none())
                    .into_iter()
                    .flat_map(children)
                    .filter(|n| n.kind() == "method_declaration")
                    .filter_map(|n| n.child_by_field_name("name"))
                    .map(|n| text(n, self.src).to_string())
                    .collect();
                let outer = std::mem::replace(&mut self.unnamed, methods);
                self.inside(parent, self.enclosing.clone(), |r| {
                    if let Some(body) = body {
                        r.walk_children(body, &mut Scope::new());
                    }
                });
                self.unnamed = outer;
            }
            "method_declaration" | "function_definition" => {
                let Some(name) = field("name").map(|n| text(n, self.src)) else {
                    return;
                };
                let enclosing = match &self.named {
                    Some(class) => format!("{class}::{name}"),
                    None if node.kind() == "method_declaration" => {
                        format!("{}::{name}", self.file)
                    }
                    None => self.names.in_namespace(name),
                };
                let mut inner = Scope::new();
                let doc = docblock(node, self.src);
                let mut params = self.parameters(field("parameters"), doc);
                // `scopeActive($query)` gets a query of its own model.
                if name.starts_with("scope")
                    && let Some(model) = self.class.as_ref()
                    && self.project.is_model(model)
                    && let Some((_, types)) = params.first_mut()
                    && types.iter().all(|t| t.is(BUILDER) && t.of.is_none())
                {
                    *types = vec![Type::holding(BUILDER, model)];
                }
                inner.extend(params);
                self.inside(self.class.clone(), enclosing, |r| {
                    r.signature(node);
                    if let Some(body) = node.child_by_field_name("body") {
                        r.walk(body, &mut inner);
                    }
                });
            }
            "anonymous_function" | "arrow_function" => self.closure(node, scope, Vec::new()),
            "assignment_expression" => {
                let (Some(left), Some(right)) = (field("left"), field("right")) else {
                    return;
                };
                self.walk(right, scope);
                self.walk(left, scope);
                match left.kind() {
                    "variable_name" => {
                        let types = self.infer(right, scope);
                        self.assign(scope, text(left, self.src), types);
                    }
                    "member_access_expression" => self.set_property(left, right, scope),
                    // `$orders[] = $order;`
                    "subscript_expression" => {
                        if let Some(list) =
                            left.named_child(0).filter(|l| l.kind() == "variable_name")
                        {
                            let name = text(list, self.src);
                            let item = each(&self.infer(right, scope), |t| {
                                vec![Type::holding("array", &t.class)]
                            });
                            let before = scope.get(name).cloned().unwrap_or_default();
                            self.assign(scope, name, combine([before, item]));
                        } else {
                            self.append(left, right, scope);
                        }
                    }
                    "list_literal" | "array_creation_expression" => {
                        self.unpack(left, right, scope);
                    }
                    _ => {}
                }
            }
            "augmented_assignment_expression" => {
                self.walk_children(node, scope);
                if let (Some(left), Some(right)) = (field("left"), field("right"))
                    && field("operator").map(|o| text(o, self.src)) == Some("??=")
                {
                    match left.kind() {
                        "variable_name" => {
                            let types =
                                combine([self.infer(left, scope), self.infer(right, scope)]);
                            self.assign(scope, text(left, self.src), types);
                        }
                        "member_access_expression" => self.set_property(left, right, scope),
                        _ => {}
                    }
                }
            }
            // From here on the other name can change it.
            "reference_assignment_expression" => {
                self.walk_children(node, scope);
                for side in [field("left"), field("right")].into_iter().flatten() {
                    self.share(side, scope);
                }
            }
            "global_declaration" => self.forget(node, scope),
            "function_static_declaration" => {
                for v in children(node) {
                    self.walk_children(v, scope);
                    self.forget_all(v.child_by_field_name("name"), scope);
                }
            }
            "return_statement" => {
                self.walk_children(node, scope);
                if let Some(value) = node.named_child(0).filter(|_| !self.in_closure) {
                    self.learn_return(value, scope);
                }
                scope.insert(DEAD.to_string(), Vec::new());
            }
            "throw_expression" | "exit_statement" => {
                self.walk_children(node, scope);
                scope.insert(DEAD.to_string(), Vec::new());
            }
            "break_statement" | "continue_statement" => {
                let levels = node.named_child(0).map(|n| text(n, self.src).parse());
                let levels = levels.and_then(|n| n.ok()).unwrap_or(1);
                self.jumps.push((levels, scope.clone()));
                scope.insert(DEAD.to_string(), Vec::new());
            }
            "if_statement" => self.branches(node, scope),
            "conditional_expression" => self.ternary(node, scope),
            "binary_expression" => self.operands(node, scope),
            "match_expression" => self.match_arms(node, scope),
            "switch_statement" => self.switch(node, scope),
            "try_statement" => self.try_catch(node, scope),
            "foreach_statement" => self.foreach(node, scope),
            "while_statement" => self.while_loop(node, scope),
            "do_statement" => self.do_loop(node, scope),
            "for_statement" => self.for_loop(node, scope),
            "member_call_expression" | "nullsafe_member_call_expression" => {
                if let Some(object) = field("object") {
                    self.walk(object, scope);
                    let receiver = self.infer(object, scope);
                    self.call(node, &receiver, scope);
                }
            }
            "scoped_call_expression" => {
                if let Some(of) = field("scope") {
                    self.walk(of, scope);
                    let receiver = self.class_reference(of, scope);
                    self.call(node, &receiver, scope);
                }
            }
            "function_call_expression" => self.function_call(node, scope),
            // `$order->customer` runs `customer()`.
            "member_access_expression" | "nullsafe_member_access_expression" => {
                self.walk_children(node, scope);
                if let (Some(object), Some(name)) = (field("object"), field("name")) {
                    let name = text(name, self.src);
                    let on = self.infer(object, scope);
                    let unknown = on.is_empty() || on.iter().any(|t| t.is(UNKNOWN));
                    if unknown
                        && text(object, self.src) != "$this"
                        && self.project.relations.contains(name)
                    {
                        self.extra
                            .push((self.enclosing.clone(), name.to_string(), false));
                    }
                    for t in on {
                        if self.project.property(&t.class, name).is_none()
                            && self.project.is_relation(&t.class, name)
                        {
                            self.reaches(&t.class, name);
                        }
                    }
                }
            }
            // `Status::Paid`, `Prices::ANNUAL`, `Page::class`, `Cache::$items`.
            "class_constant_access_expression" | "scoped_property_access_expression" => {
                let class = field("scope").or_else(|| node.named_child(0));
                for t in class
                    .map(|c| self.class_reference(c, scope))
                    .unwrap_or_default()
                {
                    self.uses_class(&t.class);
                }
                self.walk_children(node, scope);
            }
            "object_creation_expression" => {
                for t in self.infer(node, scope) {
                    self.reaches_below(&t, "__construct");
                    if self.project.method(&t.class, "__construct").is_none() {
                        self.uses_class(&t.class);
                    }
                }
                self.walk_children(node, scope);
                self.by_reference("__construct", node, scope);
            }
            "array_creation_expression" => {
                let items: Vec<_> = children(node)
                    .into_iter()
                    .filter_map(|i| i.named_child(0))
                    .collect();
                if let [class, method] = items.as_slice()
                    && let Some(method) = string_literal(*method, self.src)
                {
                    let of = match class_constant(*class, self.src) {
                        Some(written) => self.named(written),
                        None => self.infer(*class, scope),
                    };
                    for t in of {
                        self.reaches_below(&t, method);
                    }
                }
                self.walk_children(node, scope);
            }
            _ => self.walk_children(node, scope),
        }
    }

    fn branches(&mut self, node: Node<'_>, scope: &mut Scope) {
        let from = self.assigned.len();
        let before = scope.clone();
        let mut rest = scope.clone();
        let mut ends = Vec::new();
        let mut clauses = vec![node];
        clauses.extend(
            children(node)
                .into_iter()
                .filter(|n| matches!(n.kind(), "else_if_clause" | "else_clause")),
        );
        for clause in clauses {
            let body = clause.child_by_field_name("body");
            let Some(condition) = clause.child_by_field_name("condition") else {
                self.walk_some(body, &mut rest);
                break;
            };
            self.walk(condition, &mut rest);
            let mut taken = rest.clone();
            self.narrow(condition, true, &mut taken);
            self.narrow(condition, false, &mut rest);
            self.walk_some(body, &mut taken);
            ends.push(taken);
        }
        ends.push(rest);
        *scope = merge(&before, ends, &self.assigned[from..]);
    }

    fn ternary(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        let Some(condition) = field("condition") else {
            return;
        };
        self.walk(condition, scope);
        self.either(condition, field("body"), field("alternative"), scope);
    }

    fn operands(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        let (Some(left), Some(right)) = (field("left"), field("right")) else {
            return;
        };
        self.walk(left, scope);
        match field("operator").map(|o| text(o, self.src)) {
            Some("&&" | "and") => self.either(left, Some(right), None, scope),
            Some("||" | "or") => self.either(left, None, Some(right), scope),
            Some("??") => {
                let from = self.assigned.len();
                let mut taken = scope.clone();
                self.walk(right, &mut taken);
                *scope = merge(scope, vec![scope.clone(), taken], &self.assigned[from..]);
            }
            _ => self.walk(right, scope),
        }
    }

    fn match_arms(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        let condition = field("condition");
        self.walk_some(condition, scope);
        let on_true = condition.is_some_and(|c| text(c, self.src).contains("true"));
        let from = self.assigned.len();
        let mut ends = Vec::new();
        for arm in field("body").map(children).unwrap_or_default() {
            let mut taken = scope.clone();
            let tests = arm.child_by_field_name("conditional_expressions");
            self.walk_some(tests, &mut taken);
            if let Some(tests) = tests.filter(|t| on_true && t.named_child_count() == 1) {
                self.narrow(tests, true, &mut taken);
            }
            self.walk_some(arm.child_by_field_name("return_expression"), &mut taken);
            ends.push(taken);
        }
        if !ends.is_empty() {
            *scope = merge(scope, ends, &self.assigned[from..]);
        }
    }

    fn switch(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        self.walk_some(field("condition"), scope);
        let from = self.assigned.len();
        let outer = std::mem::take(&mut self.jumps);
        let mut fallen: Option<Scope> = None;
        let mut has_default = false;
        for case in field("body").map(children).unwrap_or_default() {
            has_default |= case.kind() == "default_statement";
            let mut state = match fallen.take() {
                Some(f) => merge(scope, vec![scope.clone(), f], &self.assigned[from..]),
                None => scope.clone(),
            };
            self.walk_children(case, &mut state);
            fallen = Some(state);
        }
        let mut ends = self.landed(outer);
        ends.extend(fallen);
        if !has_default {
            ends.push(scope.clone());
        }
        *scope = merge(scope, ends, &self.assigned[from..]);
    }

    fn try_catch(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        let from = self.assigned.len();
        let before = scope.clone();
        self.walk_some(field("body"), scope);
        // It can throw after any of its assignments.
        let thrown = perhaps(&before, &self.assigned[from..]);
        let mut ends = vec![scope.clone()];
        let mut last = None;
        for clause in children(node) {
            let body = clause.child_by_field_name("body");
            if clause.kind() == "finally_clause" {
                last = body;
            } else if clause.kind() == "catch_clause" {
                let mut taken = thrown.clone();
                if let (Some(types), Some(name)) = (
                    clause.child_by_field_name("type"),
                    clause.child_by_field_name("name"),
                ) {
                    let types = self.names.types(text(types, self.src));
                    let types = self.project.respelled(types);
                    self.assign(&mut taken, text(name, self.src), types);
                }
                self.walk_some(body, &mut taken);
                ends.push(taken);
            }
        }
        *scope = merge(&before, ends, &self.assigned[from..]);
        if last.is_some() {
            let dead = scope.contains_key(DEAD);
            *scope = perhaps(&before, &self.assigned[from..]);
            self.walk_some(last, scope);
            if dead {
                scope.insert(DEAD.to_string(), Vec::new());
            }
        }
    }

    fn foreach(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        let parts = children(node);
        let [over, item, ..] = parts.as_slice() else {
            return;
        };
        self.walk(*over, scope);
        self.repeat(scope, true, &|r, scope| {
            let elements = each(&r.infer(*over, scope), |t| {
                t.element().into_iter().collect()
            });
            let value = match item.kind() {
                "pair" => {
                    r.forget(*item, scope);
                    children(*item).into_iter().last()
                }
                _ => Some(*item),
            };
            let value = match value {
                Some(v) if v.kind() == "by_ref" => v.named_child(0),
                other => other,
            };
            match value {
                Some(v) if v.kind() == "variable_name" => {
                    r.assign(scope, text(v, r.src), elements);
                }
                Some(v) => r.forget(v, scope),
                None => {}
            }
            r.walk_some(field("body"), scope);
        });
    }

    fn while_loop(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        self.repeat(scope, true, &|r, scope| {
            if let Some(condition) = field("condition") {
                r.walk(condition, scope);
                r.narrow(condition, true, scope);
            }
            r.walk_some(field("body"), scope);
        });
    }

    fn do_loop(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        self.repeat(scope, false, &|r, scope| {
            r.walk_some(field("body"), scope);
            r.walk_some(field("condition"), scope);
        });
    }

    fn for_loop(&mut self, node: Node<'_>, scope: &mut Scope) {
        let field = |name| node.child_by_field_name(name);
        self.walk_some(field("initialize"), scope);
        self.repeat(scope, true, &|r, scope| {
            r.walk_some(field("condition"), scope);
            let mut cursor = node.walk();
            for body in node.children_by_field_name("body", &mut cursor) {
                r.walk(body, scope);
            }
            r.walk_some(field("update"), scope);
        });
    }

    /// Where `$this->prop` of the current code lives.
    fn owner(&self) -> String {
        self.named.clone().unwrap_or_else(|| self.file.to_string())
    }

    /// The states that leave this loop only; the others go on to the `outer` one.
    fn landed(&mut self, outer: Vec<(usize, Scope)>) -> Vec<Scope> {
        let mut here = Vec::new();
        for (levels, state) in std::mem::replace(&mut self.jumps, outer) {
            if levels > 1 {
                self.jumps.push((levels - 1, state));
            } else {
                here.push(state);
            }
        }
        here
    }

    fn walk_some(&mut self, node: Option<Node<'_>>, scope: &mut Scope) {
        if let Some(node) = node {
            self.walk(node, scope);
        }
    }

    fn assign(&mut self, scope: &mut Scope, name: &str, types: Types) {
        // Another name can change it at any time.
        let types = if scope.contains_key(&shared(name)) {
            combine([types, Vec::new()])
        } else {
            types
        };
        self.assigned.push((name.to_string(), types.clone()));
        scope.insert(name.to_string(), types);
    }

    /// `node` may now hold something else as well.
    fn weaken(&mut self, node: Node<'_>, scope: &mut Scope) {
        if node.kind() == "variable_name" {
            let name = text(node, self.src);
            let known = scope.get(name).cloned().unwrap_or_default();
            self.assign(scope, name, combine([known, Vec::new()]));
        }
    }

    fn share(&mut self, node: Node<'_>, scope: &mut Scope) {
        if node.kind() == "variable_name" {
            self.assign(scope, &shared(text(node, self.src)), Vec::new());
            self.weaken(node, scope);
        }
    }

    fn forget_all(&mut self, node: Option<Node<'_>>, scope: &mut Scope) {
        if let Some(node) = node {
            self.forget(node, scope);
        }
    }

    /// Every variable in `node` gets a value nobody can tell.
    fn forget(&mut self, node: Node<'_>, scope: &mut Scope) {
        self.depth += 1;
        if node.kind() == "variable_name" {
            self.assign(scope, text(node, self.src), Vec::new());
        } else if let Some(prop) = text(node, self.src)
            .strip_prefix("$this->")
            .filter(|p| is_name(p))
        {
            let key = (self.owner(), prop.to_string());
            add(
                self.learning.props.entry(key).or_default(),
                vec![Type::new(UNKNOWN)],
            );
        } else if self.depth <= MAX_DEPTH {
            for n in children(node) {
                self.forget(n, scope);
            }
        }
        self.depth -= 1;
    }

    /// Variables given to a parameter that is taken by reference.
    fn by_reference(&mut self, function: &str, call: Node<'_>, scope: &mut Scope) {
        let project = self.project;
        if let Some(refs) = project.refs.get(function) {
            for (i, a) in arguments(call).into_iter().enumerate() {
                if refs.contains(&i) {
                    self.weaken(a, scope);
                }
            }
        }
    }

    /// `$this->orders[] = $order;`
    fn append(&mut self, left: Node<'_>, right: Node<'_>, scope: &Scope) {
        let mut list = left;
        let mut depth = 0;
        while list.kind() == "subscript_expression"
            && let Some(inner) = list.named_child(0)
        {
            list = inner;
            depth += 1;
        }
        let Some(prop) = text(list, self.src).strip_prefix("$this->") else {
            return;
        };
        let items = self.infer(right, scope);
        let types = if depth == 1 && !items.is_empty() {
            each(&items, |t| vec![Type::holding("array", &t.class)])
        } else {
            vec![Type::new(UNKNOWN)]
        };
        let key = (self.owner(), prop.to_string());
        add(self.learning.props.entry(key).or_default(), types);
    }

    fn set_property(&mut self, left: Node<'_>, right: Node<'_>, scope: &Scope) {
        if let Some(prop) = text(left, self.src).strip_prefix("$this->") {
            let types = self.infer(right, scope);
            let types = if types.is_empty() {
                vec![Type::new(UNKNOWN)]
            } else {
                types
            };
            let key = (self.owner(), prop.to_string());
            add(self.learning.props.entry(key).or_default(), types);
        }
    }

    /// Run `yes` where `condition` held and `no` where it did not.
    fn either(
        &mut self,
        condition: Node<'_>,
        yes: Option<Node<'_>>,
        no: Option<Node<'_>>,
        scope: &mut Scope,
    ) {
        let from = self.assigned.len();
        let mut ends = Vec::new();
        for (branch, held) in [(yes, true), (no, false)] {
            let mut taken = scope.clone();
            self.narrow(condition, held, &mut taken);
            self.walk_some(branch, &mut taken);
            ends.push(taken);
        }
        *scope = merge(scope, ends, &self.assigned[from..]);
    }

    /// A loop: `body` starts from what was there before or from what an earlier round
    /// left.
    fn repeat(&mut self, scope: &mut Scope, can_skip: bool, body: &dyn Fn(&mut Self, &mut Scope)) {
        let from = self.assigned.len();
        let extra = self.extra.len();
        let outer = std::mem::take(&mut self.jumps);
        let settling = std::mem::replace(&mut self.settling, true);
        let mut entry = scope.clone();
        // Inside a loop that is being settled one round will do: the outer one repeats.
        let rounds = if settling { 0 } else { MAX_PASSES };
        for round in 0..rounds {
            body(self, &mut entry.clone());
            let next = perhaps(scope, &self.assigned[from..]);
            self.jumps.clear();
            self.extra.truncate(extra);
            if next == entry {
                break;
            }
            entry = next;
            if round + 1 == rounds {
                for (name, _) in &self.assigned[from..] {
                    if let Some(types) = entry.get_mut(name) {
                        *types = combine([std::mem::take(types), Vec::new()]);
                    }
                }
            }
            self.assigned.truncate(from);
        }
        self.settling = settling;
        let mut end = entry.clone();
        body(self, &mut end);
        let mut ends = self.landed(outer);
        ends.push(end);
        if can_skip {
            ends.push(scope.clone());
        }
        *scope = merge(scope, ends, &self.assigned[from..]);
    }

    /// What `condition` says about variables when it is `held`.
    fn facts(&self, condition: Node<'_>, held: bool, depth: usize) -> Vec<(String, Types)> {
        let field = |name| condition.child_by_field_name(name);
        if depth > MAX_DEPTH {
            return Vec::new();
        }
        let facts = |n: Option<Node<'_>>, held| {
            n.map(|n| self.facts(n, held, depth + 1))
                .unwrap_or_default()
        };
        match condition.kind() {
            "parenthesized_expression" | "match_condition_list" => {
                facts(condition.named_child(0), held)
            }
            "unary_op_expression" if field("operator").map(|o| text(o, self.src)) == Some("!") => {
                facts(field("argument"), !held)
            }
            "binary_expression" => {
                let both = match field("operator").map(|o| text(o, self.src)) {
                    Some("instanceof") => {
                        return match (field("left"), field("right")) {
                            (Some(l), Some(r))
                                if held
                                    && l.kind() == "variable_name"
                                    && matches!(r.kind(), "name" | "qualified_name") =>
                            {
                                vec![(text(l, self.src).to_string(), self.named(text(r, self.src)))]
                            }
                            _ => Vec::new(),
                        };
                    }
                    Some("&&" | "and") => held,
                    Some("||" | "or") => !held,
                    _ => return Vec::new(),
                };
                let mut left = facts(field("left"), held);
                let right = facts(field("right"), held);
                if both {
                    left.extend(right);
                    return left;
                }
                left.into_iter()
                    .filter_map(|(name, types)| {
                        let (_, other) = right.iter().find(|(n, _)| *n == name)?;
                        Some((name, combine([types, other.clone()])))
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn narrow(&self, condition: Node<'_>, held: bool, scope: &mut Scope) {
        for (name, tested) in self.facts(condition, held, 0) {
            let before = scope.get(&name).cloned().unwrap_or_default();
            let known: Types = before
                .iter()
                .filter(|t| !t.is(UNKNOWN) && !t.is(LITERAL))
                .cloned()
                .collect();
            let all = |a: &Types, b: &Types| {
                a.iter()
                    .all(|a| b.iter().any(|b| self.project.is_a(&a.class, &b.class)))
            };
            let types = if known.is_empty() || all(&tested, &known) {
                tested
            } else if all(&known, &tested) && known.len() == before.len() {
                known
            } else {
                combine([known, tested])
            };
            scope.insert(name, types);
        }
    }

    fn learn_return(&mut self, value: Node<'_>, scope: &Scope) {
        let items = elements(value);
        if items.len() > 1 {
            let parts: Vec<Types> = items.iter().map(|i| self.infer(*i, scope)).collect();
            match self.learning.tuples.entry(self.enclosing.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(parts);
                }
                Entry::Occupied(mut slot) => {
                    for (i, known) in slot.get_mut().iter_mut().enumerate() {
                        let part = parts.get(i).cloned().unwrap_or_default();
                        *known = combine([std::mem::take(known), part]);
                    }
                }
            }
        } else {
            self.learning.untupled.insert(self.enclosing.clone());
        }
        let types = self.infer(value, scope);
        let types = if types.is_empty() {
            vec![Type::new(UNKNOWN)]
        } else {
            types
        };
        let known = self.learning.returns.entry(self.enclosing.clone());
        add(known.or_default(), types);
    }

    /// `[$owner, $event] = $this->fixture();`
    fn unpack(&mut self, left: Node<'_>, right: Node<'_>, scope: &mut Scope) {
        let direct = elements(right);
        let parts: Vec<Types> = if direct.len() > 1 {
            direct.iter().map(|e| self.infer(*e, scope)).collect()
        } else {
            self.called(right, scope)
                .and_then(|method| {
                    let parts = self.learned.tuples.get(&method)?.iter().cloned();
                    let partly = self.learned.untupled.contains(&method);
                    let unknown = |p| if partly { combine([p, Vec::new()]) } else { p };
                    Some(parts.map(unknown).collect())
                })
                .unwrap_or_default()
        };
        self.forget(left, scope);
        // `[, $event]`: the commas count, not the variables.
        let mut at = 0;
        for i in 0..left.child_count() {
            let Some(item) = left.child(i as u32) else {
                continue;
            };
            if item.kind() == "," {
                at += 1;
            }
            let variable = match item.kind() {
                // With a key, its place says nothing.
                "array_element_initializer" if item.named_child_count() == 1 => item.named_child(0),
                _ => Some(item),
            };
            if let Some(variable) = variable.filter(|v| v.kind() == "variable_name") {
                let types = parts.get(at).cloned().unwrap_or_default();
                self.assign(scope, text(variable, self.src), types);
            }
        }
    }

    /// Declared types as seen from the current code: `self` is this class.
    fn here(&self, types: Types) -> Types {
        match self.this().first() {
            Some(this) => self.bound(&types, this),
            None => self.project.respelled(types),
        }
    }

    fn parameters(&self, params: Option<Node<'_>>, doc: &str) -> Vec<(String, Types)> {
        let mut params = param_types(&self.names, params, doc, self.src);
        for (_, types) in &mut params {
            *types = self.here(std::mem::take(types));
        }
        params
    }

    /// The method or function of this file that `call` runs.
    fn called(&self, call: Node<'_>, scope: &Scope) -> Option<String> {
        if call.kind() == "function_call_expression" {
            let function = call.child_by_field_name("function")?;
            return Some(self.function(text(function, self.src)));
        }
        let method = self
            .project
            .method_name(text(call.child_by_field_name("name")?, self.src));
        let on = match call.child_by_field_name("object") {
            Some(object) => self.infer(object, scope),
            None => self.class_reference(call.child_by_field_name("scope")?, scope),
        };
        on.iter()
            .find_map(|t| self.project.method(&t.class, method))
            .map(|(declaring, _)| format!("{declaring}::{method}"))
    }

    fn inside(&mut self, class: Option<String>, enclosing: String, f: impl FnOnce(&mut Self)) {
        let class = std::mem::replace(&mut self.class, class);
        let enclosing = std::mem::replace(&mut self.enclosing, enclosing);
        let in_closure = std::mem::replace(&mut self.in_closure, false);
        let assigned = std::mem::take(&mut self.assigned);
        let jumps = std::mem::take(&mut self.jumps);
        f(self);
        self.jumps = jumps;
        self.assigned = assigned;
        self.in_closure = in_closure;
        self.class = class;
        self.enclosing = enclosing;
    }

    /// Default values and attributes: `#[Limit(Plan::MAX)]`, `$size = Page::SIZE`.
    fn signature(&mut self, node: Node<'_>) {
        for part in ["attributes", "parameters"] {
            if let Some(part) = node.child_by_field_name(part) {
                self.walk(part, &mut Scope::new());
            }
        }
    }

    /// `given`: what the caller passes as the first argument, for an untyped one.
    fn closure(&mut self, node: Node<'_>, scope: &mut Scope, given: Types) {
        let by_reference: Vec<Node<'_>> = child(node, "anonymous_function_use_clause")
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .filter(|n| n.kind() == "by_ref")
            .filter_map(|n| n.named_child(0))
            .collect();
        for variable in by_reference {
            self.share(variable, scope);
        }
        let mut inner = scope.clone();
        inner.remove(DEAD);
        let params = self.parameters(node.child_by_field_name("parameters"), "");
        for (i, (name, types)) in params.into_iter().enumerate() {
            let types = if types.is_empty() && i == 0 {
                given.clone()
            } else {
                types
            };
            inner.insert(name, types);
        }
        if let Some(body) = node.child_by_field_name("body") {
            let in_closure = std::mem::replace(&mut self.in_closure, true);
            let assigned = std::mem::take(&mut self.assigned);
            let jumps = std::mem::take(&mut self.jumps);
            self.signature(node);
            self.walk(body, &mut inner);
            self.jumps = jumps;
            self.assigned = assigned;
            self.in_closure = in_closure;
        }
    }

    /// Record an implicit call to a method declared in the repository.
    fn reaches(&mut self, class: &str, method: &str) {
        if let Some((declaring, _)) = self.project.method(class, method) {
            self.extra.push((
                self.enclosing.clone(),
                format!("{declaring}::{method}"),
                true,
            ));
        }
    }

    /// Record that the code names `class`, unless it is inside it.
    fn uses_class(&mut self, class: &str) {
        if self.project.classes.contains_key(class) && self.owner() != class {
            self.extra
                .push((self.enclosing.clone(), class.to_string(), true));
        }
    }

    /// The same, on an object that can be of a subclass.
    fn reaches_below(&mut self, on: &Type, method: &str) {
        self.reaches(&on.class, method);
        if !on.exact {
            let below = self.project.implementations(&on.class, method);
            for target in below.unwrap_or_default() {
                self.extra.push((self.enclosing.clone(), target, true));
            }
        }
    }

    fn walk_arguments(&mut self, call: Node<'_>, scope: &mut Scope, given: &Types) {
        for a in arguments(call) {
            if matches!(a.kind(), "anonymous_function" | "arrow_function") {
                self.closure(a, scope, given.clone());
            } else {
                self.walk(a, scope);
            }
        }
    }

    fn call(&mut self, node: Node<'_>, receiver: &Types, scope: &mut Scope) {
        let name = node.child_by_field_name("name");
        let given = name
            .map(|n| self.passed_to_closure(receiver, text(n, self.src), node))
            .unwrap_or_default();
        // A macro's closure runs with another `$this`.
        let class = match name.map(|n| text(n, self.src)) {
            Some("macro") => self.class.take(),
            _ => self.class.clone(),
        };
        self.walk_arguments(node, scope, &given);
        self.class = class;
        let Some(name) = name.filter(|n| n.kind() == "name") else {
            return;
        };
        let at = name.start_position();
        let written = text(name, self.src);
        let project = self.project;
        let method = project.method_name(written);
        let object = node.child_by_field_name("object");
        let named = node.child_by_field_name("scope").map(|n| text(n, self.src));
        // `A::run()` and `parent::run()` run just that one.
        let fixed = named.is_some_and(|n| n != "static" && !n.starts_with('$'));
        let mut targets = Vec::new();
        let mut complete = !receiver.is_empty();
        for t in receiver.iter().filter(|t| !t.is(LITERAL)) {
            let (found, all) = self.targets(t, method, fixed);
            complete &= all;
            for target in found {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
        let on_this = object
            .map(|n| text(n, self.src))
            .or(named)
            .is_some_and(|n| matches!(n, "$this" | "self" | "static"));
        if on_this && self.unnamed.contains(method) {
            targets = vec![format!("{}::{method}", self.file)];
            complete = true;
        }
        let scoped = format!("scope{}", capitalised(method));
        if self.project.has_scope(&scoped) && !targets.iter().any(|t| self.project.declares(t)) {
            self.extra.push((self.enclosing.clone(), scoped, false));
        }
        self.sites
            .insert((at.row as u32 + 1, at.column as u32), (targets, complete));
        self.by_reference(method, node, scope);
        if DISPATCH.contains(&method) {
            let scoped = node.kind() == "scoped_call_expression";
            for t in receiver.iter().filter(|_| scoped) {
                self.dispatched(&t.class.clone());
            }
            self.dispatches_argument(node, scope);
        }
        if NAMES_RELATIONS.contains(&method) {
            for t in receiver {
                self.relations_named(t, node);
            }
        }
        for t in receiver.iter().filter(|t| t.class == LIVEWIRE_TEST) {
            if method == "call"
                && let Some(component) = &t.of
                && let Some(action) = arguments(node)
                    .first()
                    .and_then(|a| string_literal(*a, self.src))
            {
                self.reaches(&component.clone(), action);
            }
        }
    }

    /// `with('items.product:id', ['owner' => fn () => …])` runs those relation methods.
    fn relations_named(&mut self, on: &Type, call: Node<'_>) {
        let model = if on.is_query() || on.is_list() {
            on.of.clone()
        } else {
            self.project.is_model(&on.class).then(|| on.class.clone())
        };
        let Some(model) = model else { return };
        let mut paths = Vec::new();
        for a in arguments(call) {
            if a.kind() == "array_creation_expression" {
                // The first child is the key where there is one.
                paths.extend(children(a).into_iter().filter_map(|e| e.named_child(0)));
            } else {
                paths.push(a);
            }
        }
        for path in paths {
            if !matches!(path.kind(), "string" | "encapsed_string") {
                continue;
            }
            let written = text(path, self.src).trim_matches(['\'', '"']);
            let relations = written.split([':', ' ']).next().unwrap_or_default();
            let mut at = model.clone();
            for name in relations.split('.') {
                if !self.project.is_relation(&at, name) {
                    break;
                }
                self.reaches(&at, name);
                let next = self
                    .member(&Type::new(&at), name)
                    .into_iter()
                    .find_map(|t| if t.is_list() { t.of } else { Some(t.class) });
                let Some(next) = next else { break };
                at = next;
            }
        }
    }

    fn dispatches_argument(&mut self, call: Node<'_>, scope: &Scope) {
        let types = arguments(call)
            .first()
            .map(|a| self.infer(*a, scope))
            .unwrap_or_default();
        for t in types {
            self.dispatched(&t.class);
        }
    }

    /// A job runs its `handle`; an event runs its listeners.
    fn dispatched(&mut self, class: &str) {
        self.reaches_below(&Type::new(class), "handle");
        for listener in self.project.listeners.get(class).into_iter().flatten() {
            self.extra
                .push((self.enclosing.clone(), listener.clone(), true));
        }
    }

    fn function_call(&mut self, node: Node<'_>, scope: &mut Scope) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if !matches!(function.kind(), "name" | "qualified_name") {
            self.walk(function, scope);
            for t in self.infer(function, scope) {
                self.reaches_below(&t, "__invoke");
            }
            self.walk_arguments(node, scope, &Vec::new());
            return;
        }
        let written = text(function, self.src);
        let given = match written {
            "tap" | "with" => arguments(node)
                .first()
                .map(|a| self.infer(*a, scope))
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        self.walk_arguments(node, scope, &given);
        // A qualified name goes by its last part.
        let at = children(function)
            .last()
            .filter(|_| function.kind() == "qualified_name")
            .unwrap_or(&function)
            .start_position();
        self.sites.insert(
            (at.row as u32 + 1, at.column as u32),
            (vec![self.function(written)], true),
        );
        let local = written.rsplit('\\').next().unwrap_or(written);
        self.by_reference(local, node, scope);
        let first = arguments(node).into_iter().next();
        match (local, first) {
            ("assert" | "abort_unless" | "throw_unless", Some(condition)) => {
                self.narrow(condition, true, scope);
            }
            ("abort_if" | "throw_if", Some(condition)) => self.narrow(condition, false, scope),
            ("abort" | "dd", _) => {
                scope.insert(DEAD.to_string(), Vec::new());
            }
            _ => {}
        }
        if DISPATCH.contains(&written) {
            self.dispatches_argument(node, scope);
        }
    }

    /// PHP looks in the namespace, then globally. One that is not in the repository
    /// is written `\name`, which no method can be confused with.
    fn function(&self, written: &str) -> String {
        let known = |f: &String| self.project.functions.contains_key(f);
        if let Some(absolute) = written.strip_prefix('\\') {
            let absolute = absolute.to_string();
            return if known(&absolute) {
                absolute
            } else {
                written.to_string()
            };
        }
        if written.contains('\\') {
            return Some(self.names.class(written))
                .filter(known)
                .unwrap_or_else(|| format!("\\{}", self.names.class(written)));
        }
        if let Some(imported) = self.names.functions.get(&written.to_ascii_lowercase()) {
            return Some(imported.clone())
                .filter(known)
                .unwrap_or_else(|| format!("\\{imported}"));
        }
        [self.names.in_namespace(written), written.to_string()]
            .into_iter()
            .find(known)
            .unwrap_or_else(|| format!("\\{written}"))
    }

    fn this(&self) -> Types {
        match &self.class {
            Some(class) => vec![Type::new(class)],
            // Pest binds the closures of a test file to the application's test case.
            None if self.file.starts_with("tests/")
                && self.project.classes.contains_key("Tests\\TestCase") =>
            {
                vec![Type::new("Tests\\TestCase")]
            }
            None => Vec::new(),
        }
    }

    fn named(&self, written: &str) -> Types {
        match written {
            "self" | "static" => self.this(),
            "parent" => self
                .class
                .as_ref()
                .and_then(|c| self.project.classes.get(c))
                .and_then(|c| c.parents.first())
                .map(Type::new)
                .into_iter()
                .collect(),
            _ if is_name(written) => self
                .project
                .respelled(vec![Type::new(self.names.class(written))]),
            _ => Vec::new(),
        }
    }

    fn class_reference(&self, node: Node<'_>, scope: &Scope) -> Types {
        match node.kind() {
            "name" | "qualified_name" | "relative_scope" => self.named(text(node, self.src)),
            _ => self.infer(node, scope),
        }
    }

    /// The type of an expression; empty when it is not written down.
    fn infer(&self, node: Node<'_>, scope: &Scope) -> Types {
        self.infer_at(node, scope, 0)
    }

    fn infer_at(&self, node: Node<'_>, scope: &Scope, depth: usize) -> Types {
        if depth > MAX_DEPTH {
            return Vec::new();
        }
        let infer = |n: Node<'_>| self.infer_at(n, scope, depth + 1);
        let field = |name| node.child_by_field_name(name);
        let either = |a: Option<Node<'_>>, b: Option<Node<'_>>| {
            combine([a, b].map(|n| n.map(infer).unwrap_or_default()))
        };
        match node.kind() {
            "variable_name" => match text(node, self.src) {
                "$this" => self.this(),
                name => scope.get(name).cloned().unwrap_or_default(),
            },
            "null" | "string" | "encapsed_string" | "integer" | "float" | "boolean" | "heredoc"
            | "nowdoc" => vec![Type::new(LITERAL)],
            "parenthesized_expression" | "clone_expression" | "error_suppression_expression" => {
                node.named_child(0).map(infer).unwrap_or_default()
            }
            "assignment_expression" => field("right").map(infer).unwrap_or_default(),
            "conditional_expression" => {
                either(field("body").or(field("condition")), field("alternative"))
            }
            "binary_expression" if field("operator").map(|o| text(o, self.src)) == Some("??") => {
                either(field("left"), field("right"))
            }
            "match_expression" => {
                let arms = field("body").map(children).unwrap_or_default();
                combine(
                    arms.iter()
                        .filter_map(|arm| arm.child_by_field_name("return_expression"))
                        .filter(|value| value.kind() != "throw_expression")
                        .map(infer),
                )
            }
            "object_creation_expression" => match node.named_child(0) {
                Some(n) if matches!(n.kind(), "name" | "qualified_name") => {
                    let named = self.named(text(n, self.src));
                    match text(n, self.src) {
                        "static" => named,
                        _ => named.into_iter().map(Type::exactly).collect(),
                    }
                }
                Some(n) if n.kind() == "anonymous_class" => child(n, "base_clause")
                    .and_then(|b| b.named_child(0))
                    .map(|p| self.named(text(p, self.src)))
                    .unwrap_or_default(),
                _ => Vec::new(),
            },
            "array_creation_expression" => {
                let mut cursor = node.walk();
                let items: Vec<Node<'_>> = node
                    .named_children(&mut cursor)
                    .filter(|n| n.kind() != "comment")
                    .take(MAX_ITEMS + 1)
                    .collect();
                if items.is_empty() {
                    return vec![Type::new(LITERAL)];
                }
                let mut values: Vec<Types> = items
                    .iter()
                    .take(MAX_ITEMS)
                    .map(|i| {
                        let value = i
                            .named_child((i.named_child_count() as u32).saturating_sub(1))
                            .filter(|v| v.kind() != "variadic_unpacking");
                        value.map(infer).unwrap_or_default()
                    })
                    .collect();
                if items.len() > MAX_ITEMS {
                    values.push(Vec::new());
                }
                combine(values)
                    .iter()
                    .filter(|t| !t.is(LITERAL))
                    .map(|t| Type::holding("array", &t.class))
                    .collect()
            }
            "class_constant_access_expression" => {
                let on = node
                    .named_child(0)
                    .filter(|_| class_constant(node, self.src).is_none())
                    .map(|n| self.named(text(n, self.src)))
                    .unwrap_or_default();
                on.into_iter()
                    .filter(|t| self.project.is_enum(&t.class))
                    .collect()
            }
            "subscript_expression" => {
                let on = node.named_child(0).map(infer).unwrap_or_default();
                if on.iter().any(|t| t.class == APPLICATION) {
                    return self.made(node.named_child(1));
                }
                each(&on, |t| t.element().into_iter().collect())
            }
            "member_access_expression" | "nullsafe_member_access_expression" => {
                let Some(name) = field("name").map(|n| text(n, self.src)) else {
                    return Vec::new();
                };
                let on = field("object").map(infer).unwrap_or_default();
                let this = field("object").map(|o| text(o, self.src)) == Some("$this");
                let declared = each(&on, |t| self.member(t, name));
                if !declared.is_empty() || !this {
                    return declared;
                }
                let owner = self.owner();
                let key = (owner.clone(), name.to_string());
                let found = self.learned.props.get(&key).cloned().unwrap_or_default();
                // A class below or above this one can set it too.
                let elsewhere = self.project.set_elsewhere(&owner, name)
                    || self.project.classes.get(&owner).is_some_and(|c| {
                        !c.props.contains_key(name) && self.project.property(&owner, name).is_some()
                    });
                if elsewhere {
                    combine([found, Vec::new()])
                } else {
                    combine([found])
                }
            }
            "scoped_property_access_expression" => {
                let Some(name) = field("name").map(|n| text(n, self.src)) else {
                    return Vec::new();
                };
                let on = field("scope")
                    .map(|s| self.class_reference(s, scope))
                    .unwrap_or_default();
                each(&on, |t| self.member(t, name.trim_start_matches('$')))
            }
            "member_call_expression" | "nullsafe_member_call_expression" => {
                let on = field("object").map(infer).unwrap_or_default();
                self.returned(node, &on)
            }
            "scoped_call_expression" => {
                let on = field("scope")
                    .map(|s| self.class_reference(s, scope))
                    .unwrap_or_default();
                self.returned(node, &on)
            }
            "function_call_expression" => {
                let Some(function) = field("function") else {
                    return Vec::new();
                };
                let first = arguments(node).into_iter().next();
                match text(function, self.src) {
                    "app" | "resolve" if first.is_some() => self.made(first),
                    "app" => vec![Type::new(APPLICATION)],
                    "auth" => vec![Type::new("Illuminate\\Contracts\\Auth\\Factory")],
                    "request" if first.is_none() => vec![Type::new("Illuminate\\Http\\Request")],
                    "livewire" => self.livewire(first),
                    "now" | "today" => vec![Type::new(CARBON)],
                    "tap" | "optional" | "with" => first.map(infer).unwrap_or_default(),
                    name => {
                        let function = self.function(name);
                        let declared = self.project.functions.get(&function).map(|f| &f.returns);
                        let types = declared
                            .filter(|t| !t.is_empty())
                            .or_else(|| self.learned.returns.get(&function))
                            .cloned();
                        self.project.respelled(combine(types))
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    /// What the container makes for `X::class`.
    fn made(&self, argument: Option<Node<'_>>) -> Types {
        argument
            .and_then(|a| class_constant(a, self.src))
            .map(|c| self.named(c))
            .unwrap_or_default()
    }

    fn livewire(&self, component: Option<Node<'_>>) -> Types {
        self.made(component)
            .iter()
            .map(|t| Type::holding(LIVEWIRE_TEST, &t.class))
            .collect()
    }

    /// `$order->customer`: a property, or an Eloquent relation read as one.
    fn member(&self, on: &Type, name: &str) -> Types {
        // `app` of a service provider, command or test case.
        if name == "app" && self.project.property(&on.class, name).is_none() {
            return vec![Type::new(APPLICATION)];
        }
        let relation = self
            .project
            .method(&on.class, name)
            .map(|(_, m)| self.bound(&m.returns, on))
            .unwrap_or_default();
        for r in relation {
            if let (Some(kind), Some(of)) = (r.class.strip_prefix(RELATIONS), &r.of) {
                return vec![if kind.contains("Many") {
                    Type::holding(COLLECTION, of)
                } else {
                    Type::new(of)
                }];
            }
        }
        self.project
            .property(&on.class, name)
            .map(|types| {
                let types = self.bound(types, on);
                let guessed = |_: &str, c: &Class| c.guessed.contains(name).then_some(());
                let project = self.project;
                if project
                    .find(&on.class, &mut HashSet::new(), &guessed)
                    .is_some()
                    && project.set_elsewhere(&on.class, name)
                {
                    combine([types, Vec::new()])
                } else {
                    types
                }
            })
            .unwrap_or_default()
    }

    /// `static` in a declaration, replaced by the class it was reached through.
    fn bound(&self, types: &Types, on: &Type) -> Types {
        let bound = types
            .iter()
            .map(|t| {
                if t.class == STATIC {
                    on.clone()
                } else if t.of.as_deref() == Some(STATIC) {
                    Type::holding(&t.class, &on.class)
                } else {
                    t.clone()
                }
            })
            .collect();
        self.project.respelled(bound)
    }

    fn returned(&self, call: Node<'_>, on: &Types) -> Types {
        let Some(name) = call
            .child_by_field_name("name")
            .filter(|n| n.kind() == "name")
        else {
            return Vec::new();
        };
        let method = self.project.method_name(text(name, self.src));
        let first = arguments(call).into_iter().next();
        each(on, |t| self.returns(t, method, first))
    }

    fn returns(&self, on: &Type, method: &str, first: Option<Node<'_>>) -> Types {
        let class = on.class.as_str();
        if let Some((declaring, m)) = self.project.method(class, method) {
            if m.returns.is_empty() {
                let own = format!("{declaring}::{method}");
                let learned = self.learned.returns.get(&own).cloned().unwrap_or_default();
                let overridden = !on.exact
                    && self
                        .project
                        .implementations(class, method)
                        .is_none_or(|all| all.iter().any(|m| *m != own));
                return if overridden {
                    combine([learned, Vec::new()])
                } else {
                    combine([learned])
                };
            }
            return self.bound(&m.returns, on);
        }
        if self.project.is_enum(class) {
            return match method {
                "from" | "tryFrom" => vec![Type::new(class)],
                "cases" => vec![Type::holding("array", class)],
                _ => Vec::new(),
            };
        }
        if class.contains("Carbon") {
            let same = [
                "add", "sub", "start", "end", "set", "copy", "next", "previous",
            ];
            return if same.iter().any(|p| method.starts_with(p)) || CARBON_MAKERS.contains(&method)
            {
                vec![on.clone()]
            } else {
                Vec::new()
            };
        }
        if class == TEST_RESPONSE {
            return if method.starts_with("assert") {
                vec![on.clone()]
            } else {
                Vec::new()
            };
        }
        if self.project.extends(class, &[TEST_CASE]) {
            let verb = method.trim_end_matches("Json");
            return match verb {
                "get" | "post" | "put" | "patch" | "delete" | "json" | "call" | "options" => {
                    vec![Type::new(TEST_RESPONSE)]
                }
                "actingAs" | "followingRedirects" | "from" | "freezeTime" => vec![on.clone()],
                _ if verb.starts_with("with") => vec![on.clone()],
                _ => Vec::new(),
            };
        }
        // Fluent setters a mail, notification or job inherits.
        if self.project.classes.contains_key(class)
            && matches!(
                method,
                "locale"
                    | "to"
                    | "cc"
                    | "bcc"
                    | "onQueue"
                    | "onConnection"
                    | "delay"
                    | "afterCommit"
            )
        {
            return vec![on.clone()];
        }
        if (class == APPLICATION
            || class.ends_with("\\Facades\\App")
            || class.ends_with("\\Container"))
            && matches!(method, "make" | "get" | "makeWith" | "build")
        {
            return self.made(first);
        }
        if class.starts_with("Livewire\\") {
            return match (class, method) {
                (LIVEWIRE_TEST, _) => vec![on.clone()],
                (_, "test") => self.livewire(first),
                (_, "actingAs" | "withQueryParams" | "withCookies" | "withHeaders") => {
                    vec![on.clone()]
                }
                _ => Vec::new(),
            };
        }
        if method == "user"
            && (class.ends_with("\\Request")
                || class.ends_with("\\Facades\\Auth")
                || class.starts_with("Illuminate\\Contracts\\Auth\\")
                || self
                    .project
                    .outside(class)
                    .is_some_and(|o| o.ends_with("\\FormRequest")))
        {
            return self.project.user.iter().map(Type::new).collect();
        }
        if class.starts_with("Illuminate\\Contracts\\Auth\\") && method == "guard" {
            return vec![on.clone()];
        }
        if on.of.is_some() && self.project.extends(class, &[FACTORY]) {
            return match method {
                "create" | "make" | "createOne" | "makeOne" | "createQuietly" => {
                    on.of.as_deref().map(Type::new).into_iter().collect()
                }
                _ => vec![on.clone()],
            };
        }
        if self.project.is_model(class) {
            return match method {
                "factory" => vec![self.factory(class)],
                "fresh" | "refresh" | "replicate" | "load" | "loadMissing" | "loadCount"
                | "fill" | "forceFill" | "setRelation" | "makeVisible" | "makeHidden"
                | "append" => {
                    vec![on.clone()]
                }
                _ if method.starts_with("get") && !matches!(method, "get" | "getQuery") => {
                    Vec::new()
                }
                _ => queried(&Type::holding(BUILDER, class), method),
            };
        }
        if on.is_query() {
            return queried(on, method);
        }
        if on.is_list() {
            let mut out = listed(on, method);
            if matches!(
                method,
                "merge" | "concat" | "push" | "prepend" | "put" | "union" | "replace" | "add"
            ) {
                out.push(Type::holding(&on.class, UNKNOWN));
            }
            return out;
        }
        Vec::new()
    }

    fn factory(&self, model: &str) -> Type {
        let relative = model.strip_prefix("App\\Models\\").unwrap_or(model);
        let conventional = format!("Database\\Factories\\{relative}Factory");
        let class = if self.project.classes.contains_key(&conventional) {
            conventional
        } else {
            FACTORY.to_string()
        };
        Type::holding(class, model)
    }

    /// The first argument of a closure passed to `method` of `on`.
    fn passed_to_closure(&self, on: &Types, method: &str, call: Node<'_>) -> Types {
        each(on, |t| {
            let mut out = Vec::new();
            let query = if self.project.is_model(&t.class) {
                Type::holding(BUILDER, &t.class)
            } else {
                t.clone()
            };
            if query.is_query() {
                match method {
                    _ if MODEL_EVENTS.contains(&method) => out.push(t.clone()),
                    // Its own method: what it passes is its own business.
                    _ if self.project.method(&t.class, method).is_some() => {}
                    "each" | "eachById" | "map" => out.extend(query.element()),
                    "chunk" | "chunkById" => {
                        out.extend(query.of.as_deref().map(|of| Type::holding(COLLECTION, of)));
                    }
                    _ if method.contains("Has") || method.starts_with("has") => {
                        let relation = arguments(call)
                            .first()
                            .and_then(|a| string_literal(*a, self.src))
                            .zip(query.of.as_deref())
                            .and_then(|(name, of)| self.project.method(of, name));
                        for r in relation.map(|(_, m)| &m.returns).into_iter().flatten() {
                            out.extend(r.of.as_deref().map(|of| Type::holding(BUILDER, of)));
                        }
                    }
                    _ => out.push(query),
                }
            } else if query.is_list() {
                match method {
                    "reduce" | "macro" => {}
                    "tap" | "pipe" | "when" | "unless" | "whenNotEmpty" => out.push(query),
                    _ => out.extend(query.element()),
                }
            }
            out
        })
    }

    /// The methods `method` of `on` can be, and whether these are all. `fixed`: no
    /// subclass can stand in for the class.
    fn targets(&self, on: &Type, method: &str, fixed: bool) -> (Vec<String>, bool) {
        let project = self.project;
        let class = on.class.as_str();
        if on.is(UNKNOWN) || class == "array" {
            return (Vec::new(), false);
        }
        if let Some(original) = project.aliased(class, method) {
            return (vec![original], false);
        }
        let fixed = fixed || on.exact;
        let named = !project.unnamed.contains(class);
        let below = |mut out: Vec<String>| match project.implementations(class, method) {
            Some(found) => {
                for f in found {
                    if !out.contains(&f) {
                        out.push(f);
                    }
                }
                (out, named)
            }
            None => (out, false),
        };
        if let Some((declaring, m)) = project.method(class, method) {
            let own = vec![format!("{declaring}::{method}")];
            if m.is_abstract
                && let Some(bound) = self.maps.bound(class)
                && let Some((concrete, _)) = project.method(bound, method)
            {
                // The container can still give some places another one.
                return ([own, vec![format!("{concrete}::{method}")]].concat(), false);
            }
            return if fixed && !m.is_abstract {
                (own, true)
            } else {
                below(own)
            };
        }
        // A query runs the model's scopes: `active()` is `scopeActive()`.
        let model = if on.is_query() {
            on.of.as_deref()
        } else {
            project.is_model(class).then_some(class)
        };
        if let Some(model) = model {
            let scope = format!("scope{}", capitalised(method));
            for name in [scope.as_str(), method] {
                if let Some((declaring, _)) = project.method(model, name) {
                    let mut out = vec![format!("{declaring}::{name}")];
                    let below = project.implementations(model, name);
                    let all = below.is_some();
                    out.extend(below.unwrap_or_default());
                    out.dedup();
                    return (out, all);
                }
            }
        }
        if let Some(concrete) = self.maps.facade(class) {
            let target = match project.method(concrete, method) {
                Some((declaring, _)) => format!("{declaring}::{method}"),
                None => format!("{concrete}::{method}"),
            };
            return (vec![target], true);
        }
        let magic = ["__call", "__callStatic"]
            .iter()
            .any(|m| project.method(class, m).is_some());
        let outside = project.outside(class).map(|c| format!("{c}::{method}"));
        // Nothing in the repository declares it, so there is no contract to go by.
        let unmapped = outside
            .as_ref()
            .is_some_and(|o| o.contains("\\Facades\\Facade::"));
        let certain = outside.is_some() && !magic && !unmapped;
        let (targets, all) = if fixed {
            (outside.into_iter().collect(), true)
        } else {
            below(outside.into_iter().collect())
        };
        // `Authenticatable $user` is `App\Models\User` by way of a class in `vendor/`.
        let hidden = (!fixed || project.is_model(class))
            && (!project.classes.contains_key(class) || project.is_model(class))
            && !(on.is_query() || on.is_list() || project.is_model(class))
                | !QUERY_METHODS.contains(&method)
            && !class.contains("Carbon")
            && !on.is(TEST_RESPONSE)
            && !on.is(LIVEWIRE_TEST)
            && project.open.contains(method);
        (targets, all && certain && !hidden)
    }
}

/// What a query on `on.of` returns.
fn queried(on: &Type, method: &str) -> Types {
    let of = on.of.as_deref();
    match method {
        "first" | "firstOrFail" | "find" | "findOrFail" | "findOrNew" | "sole" | "create"
        | "createQuietly" | "forceCreate" | "make" | "firstOrCreate" | "firstOrNew"
        | "createOrFirst" | "updateOrCreate" | "firstWhere" | "save" => {
            of.map(Type::new).into_iter().collect()
        }
        "get" | "all" | "paginate" | "simplePaginate" | "cursorPaginate" | "cursor" | "lazy"
        | "lazyById" | "getResults" | "findMany" | "createMany" => of
            .map(|m| Type::holding(COLLECTION, m))
            .into_iter()
            .collect(),
        "count" | "exists" | "doesntExist" | "sum" | "avg" | "min" | "max" | "value" | "pluck"
        | "update" | "delete" | "insert" | "increment" | "decrement" | "toSql" | "chunk"
        | "chunkById" | "each" | "sync" | "attach" | "detach" | "upsert" => Vec::new(),
        _ => vec![on.clone()],
    }
}

/// What a method of a collection of `on.of` returns.
fn listed(on: &Type, method: &str) -> Types {
    match method {
        "first" | "last" | "firstWhere" | "firstOrFail" | "find" | "sole" | "pop" | "shift"
        | "random" | "get" | "pull" => on.element().into_iter().collect(),
        "filter" | "reject" | "values" | "take" | "skip" | "unique" | "each" | "load"
        | "loadMissing" | "merge" | "reverse" | "concat" | "slice" | "push" | "keyBy" | "fresh"
        | "shuffle" | "getCollection" | "items" | "only" | "except" | "diff" | "intersect"
        | "tap" | "collect" | "toBase" | "all" => vec![on.clone()],
        _ if method.starts_with("where") || method.starts_with("sort") => vec![on.clone()],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
