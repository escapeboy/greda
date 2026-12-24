//! Which method a PHP call reaches, read from source alone.
//!
//! `$this->recorder->record()` names no class, so the structural graph can only say
//! "something calls a `record`". The class is almost always written down nearby: a
//! typed property or parameter, `new X`, `app(X::class)`, a return type, an Eloquent
//! relation. [`Project`] holds those declarations for a repository and
//! [`Project::calls`] follows them for every call in a file.
//!
//! A receiver whose type is not written down stays unresolved. It is never guessed.

use std::collections::{BTreeMap, HashMap, HashSet};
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
const MAX_DEPTH: usize = 150;

/// A class, with the class it holds where that matters: `Builder<Order>`,
/// `Collection<Order>`, `array<Order>`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Type {
    class: String,
    of: Option<String>,
}

impl Type {
    fn new(class: impl Into<String>) -> Self {
        Self {
            class: class.into(),
            of: None,
        }
    }

    fn holding(class: impl Into<String>, of: &str) -> Self {
        Self {
            class: class.into(),
            of: Some(of.to_string()),
        }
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

#[derive(Debug, Default)]
struct Method {
    returns: Types,
    is_abstract: bool,
    /// The declared type of the first parameter: the event, for a listener.
    first_param: Types,
}

#[derive(Debug, Default)]
struct Class {
    is_enum: bool,
    /// Eloquent `casts()`: attribute → class. Kept only where the class is an enum.
    casts: Vec<(String, String)>,
    /// `extends`, then `implements`.
    parents: Vec<String>,
    traits: Vec<String>,
    methods: BTreeMap<String, Method>,
    props: BTreeMap<String, Types>,
}

/// The declarations of one repository.
#[derive(Debug, Default)]
pub struct Project {
    classes: BTreeMap<String, Class>,
    functions: BTreeMap<String, Types>,
    children: HashMap<String, Vec<String>>,
    /// Event class → the `handle` methods that take it.
    listeners: HashMap<String, Vec<String>>,
    /// The class of the signed-in user, if the repository has exactly one.
    user: Option<String>,
}

/// The declarations of one file, to tell whether an edit changed more than a body.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Shape {
    pub hash: u64,
    pub classes: Vec<String>,
    /// `Class::method`.
    pub members: Vec<String>,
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

/// A file's namespace and imports.
#[derive(Default)]
struct Names {
    namespace: String,
    uses: HashMap<String, String>,
}

impl Names {
    fn read(root: Node<'_>, src: &[u8]) -> Self {
        let mut names = Self::default();
        names.collect(root, src);
        names
    }

    fn collect(&mut self, node: Node<'_>, src: &[u8]) {
        for n in children(node) {
            match n.kind() {
                "namespace_definition" => {
                    if let Some(name) = n.child_by_field_name("name")
                        && self.namespace.is_empty()
                    {
                        self.namespace = text(name, src).to_string();
                    }
                    if let Some(body) = n.child_by_field_name("body") {
                        self.collect(body, src);
                    }
                }
                "namespace_use_declaration" => self.import(text(n, src)),
                _ => {}
            }
        }
    }

    /// `use A\B, C\D as E;` and `use A\{B, C as D};`
    fn import(&mut self, statement: &str) {
        let body = statement.trim_start_matches("use").trim_end_matches(';');
        let (prefix, list) = match body.split_once('{') {
            Some((prefix, list)) => (prefix.trim(), list.trim_end().trim_end_matches('}')),
            None => ("", body),
        };
        for item in list.split(',') {
            let mut words = item.split_whitespace();
            let Some(path) = words.next() else { continue };
            if matches!(path, "function" | "const") || prefix.starts_with("function ") {
                continue;
            }
            let full = format!("{prefix}{path}");
            let full = full.trim_start_matches('\\');
            let alias = match (words.next(), words.next()) {
                (Some(_), Some(alias)) => alias,
                _ => full.rsplit('\\').next().unwrap_or(full),
            };
            self.uses.insert(alias.to_string(), full.to_string());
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
        match self.uses.get(head) {
            Some(base) => format!("{base}{tail}"),
            None => self.in_namespace(written),
        }
    }

    /// A type as written in a declaration or a docblock.
    fn types(&self, written: &str) -> Types {
        let mut out = Vec::new();
        for part in split_top(written, &['|', '&']) {
            let part = part.trim().trim_start_matches('?');
            let part = part.trim_start_matches('(').trim_end_matches(')').trim();
            if let Some(item) = part.strip_suffix("[]") {
                for t in self.types(item) {
                    add(&mut out, vec![Type::holding("array", &t.class)]);
                }
                continue;
            }
            let (base, args) = match part.split_once('<') {
                Some((base, args)) => (base.trim(), args.trim_end_matches('>')),
                None => (part, ""),
            };
            let class = match base {
                "self" | "static" | "$this" => STATIC.to_string(),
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
            let of = held
                .and_then(|a| self.types(a).into_iter().next())
                .map(|t| t.class);
            if class == "array" && of.is_none() {
                continue;
            }
            add(&mut out, vec![Type { class, of }]);
        }
        out
    }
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
    let from_doc = documented.map(|d| names.types(d)).unwrap_or_default();
    if from_doc.is_empty() {
        node.map(|n| names.types(text(n, src))).unwrap_or_default()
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
            for (name, returns) in part.functions {
                project.functions.entry(name).or_insert(returns);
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
        }
        project
    }

    /// What other files can see of `src`.
    pub fn shape(src: &[u8]) -> Shape {
        let project = Self::of_file(src);
        let members = project
            .classes
            .iter()
            .flat_map(|(name, c)| c.methods.keys().map(move |m| format!("{name}::{m}")));
        let mut hash = std::hash::DefaultHasher::new();
        format!("{:?}{:?}", project.classes, project.functions).hash(&mut hash);
        Shape {
            hash: hash.finish(),
            members: members.collect(),
            classes: project.classes.keys().cloned().collect(),
        }
    }

    fn link(&mut self) {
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
        self.listeners.values_mut().for_each(|l| l.sort());
        if let [only] = users.as_slice() {
            self.user = Some(only.clone());
        }
    }

    fn declarations(&mut self, node: Node<'_>, names: &Names, src: &[u8], depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for n in children(node) {
            if n.kind() == "function_definition" {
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
                        .or_insert(returns);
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

    /// The method `name` of `class`, and the class that declares it.
    fn method(&self, class: &str, name: &str) -> Option<(String, &Method)> {
        self.find(class, &mut HashSet::new(), &|declaring, c| {
            c.methods.get(name).map(|m| (declaring.to_string(), m))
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
        if !seen.insert(class.to_string()) {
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
        while seen.insert(at.clone()) {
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

    /// Methods below `class` that a call to its abstract `method` runs.
    fn implementations(&self, class: &str, method: &str) -> Vec<String> {
        let mut out = Vec::new();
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
                    out.push(format!("{declaring}::{method}"));
                }
            }
        }
        out.sort();
        out.dedup();
        out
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
        };
        reader.walk(tree.root_node(), &mut Scope::new());
        if !reader.learned.is_empty() {
            // A helper is often written below its first use.
            reader.sites.clear();
            reader.extra.clear();
            reader.walk(tree.root_node(), &mut Scope::new());
        }
        let Reader { sites, extra, .. } = reader;

        let mut out: Vec<Call> = extractor
            .call_sites(&tree, src, file)
            .into_iter()
            .map(|cs| Call {
                targets: sites.get(&(cs.line, cs.col)).cloned().unwrap_or_default(),
                src: cs.enclosing_qname,
                name: Some(cs.name),
                receiver: cs.receiver,
            })
            .collect();
        out.extend(extra.into_iter().map(|(src, target)| Call {
            src,
            name: None,
            receiver: None,
            targets: vec![target],
        }));
        out
    }
}

fn read_class(node: Node<'_>, names: &Names, src: &[u8]) -> Class {
    let mut class = Class {
        is_enum: node.kind() == "enum_declaration",
        ..Class::default()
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
    class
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
                let slot = class.props.entry(prop.to_string()).or_default();
                if slot.is_empty() {
                    slot.clone_from(given);
                }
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

/// Marks a variable whose type came from `instanceof`, so the next one replaces it.
fn narrowed(variable: &str) -> String {
    format!("{variable} instanceof")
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
#[derive(Default)]
struct Learned {
    /// Method → what its undeclared `return` gives.
    returns: HashMap<String, Types>,
    /// Method → the parts of `return [$owner, $event];`.
    tuples: HashMap<String, Vec<Types>>,
    /// (class, or file in a Pest test; property) → what is assigned to it.
    props: HashMap<(String, String), Types>,
}

impl Learned {
    fn is_empty(&self) -> bool {
        self.returns.is_empty() && self.tuples.is_empty() && self.props.is_empty()
    }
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
    /// (line, column) of the called name → methods reached.
    sites: HashMap<(u32, u32), Vec<String>>,
    /// Calls that are not written as one: `new X`, `[X::class, 'm']`, a dispatched job.
    extra: Vec<(String, String)>,
    depth: usize,
    in_closure: bool,
    learned: Learned,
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
            "comment" => {
                for (written, rest) in doc_tags(text(node, self.src), "@var") {
                    if let Some(var) = rest
                        .split_whitespace()
                        .next()
                        .filter(|v| v.starts_with('$'))
                    {
                        scope.insert(var.to_string(), self.names.types(written));
                    }
                }
            }
            kind if is_class_like(kind) => {
                let Some(name) = field("name") else { return };
                let class = self.names.in_namespace(text(name, self.src));
                let outer = self.named.replace(class.clone());
                let unnamed = std::mem::take(&mut self.unnamed);
                self.inside(Some(class.clone()), class, |r| {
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
                inner.extend(param_types(&self.names, field("parameters"), doc, self.src));
                self.inside(self.class.clone(), enclosing, |r| {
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
                        let name = text(left, self.src);
                        scope.remove(&narrowed(name));
                        scope.insert(name.to_string(), types);
                    }
                    "member_access_expression" => {
                        let types = self.infer(right, scope);
                        if let Some(prop) = text(left, self.src).strip_prefix("$this->")
                            && !types.is_empty()
                        {
                            let key = (self.owner(), prop.to_string());
                            add(self.learned.props.entry(key).or_default(), types);
                        }
                    }
                    "list_literal" | "array_creation_expression" => {
                        self.unpack(left, right, scope);
                    }
                    _ => {}
                }
            }
            "return_statement" => {
                self.walk_children(node, scope);
                if let Some(value) = node.named_child(0).filter(|_| !self.in_closure) {
                    self.learn_return(value, scope);
                }
            }
            "binary_expression"
                if field("operator").map(|o| text(o, self.src)) == Some("instanceof") =>
            {
                self.walk_children(node, scope);
                if let (Some(left), Some(right)) = (field("left"), field("right"))
                    && left.kind() == "variable_name"
                    && matches!(right.kind(), "name" | "qualified_name")
                {
                    // Also right after `if (! $x instanceof A) { return; }`.
                    let name = text(left, self.src);
                    let marker = narrowed(name);
                    if scope.get(name).is_none_or(Vec::is_empty) || scope.contains_key(&marker) {
                        scope.insert(name.to_string(), self.named(text(right, self.src)));
                        scope.insert(marker, Vec::new());
                    }
                }
            }
            "foreach_statement" => {
                let parts = children(node);
                if let [over, item, ..] = parts.as_slice() {
                    self.walk(*over, scope);
                    let item = match item.kind() {
                        "pair" => children(*item).into_iter().last(),
                        _ => Some(*item),
                    };
                    if let Some(item) = item.filter(|i| i.kind() == "variable_name") {
                        let elements = self.infer(*over, scope);
                        scope.insert(
                            text(item, self.src).to_string(),
                            elements.iter().filter_map(Type::element).collect(),
                        );
                    }
                }
                if let Some(body) = field("body") {
                    self.walk(body, scope);
                }
            }
            "catch_clause" => {
                if let (Some(types), Some(name)) = (field("type"), field("name")) {
                    let types = self.names.types(text(types, self.src));
                    scope.insert(text(name, self.src).to_string(), types);
                }
                if let Some(body) = field("body") {
                    self.walk(body, scope);
                }
            }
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
                    for t in self.infer(object, scope) {
                        if self.project.property(&t.class, name).is_none()
                            && self.project.is_relation(&t.class, name)
                        {
                            self.reaches(&t.class, name);
                        }
                    }
                }
            }
            "object_creation_expression" => {
                for t in self.infer(node, scope) {
                    self.reaches(&t.class, "__construct");
                }
                self.walk_children(node, scope);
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
                        self.reaches(&t.class, method);
                    }
                }
                self.walk_children(node, scope);
            }
            _ => self.walk_children(node, scope),
        }
    }

    /// Where `$this->prop` of the current code lives.
    fn owner(&self) -> String {
        self.named.clone().unwrap_or_else(|| self.file.to_string())
    }

    fn learn_return(&mut self, value: Node<'_>, scope: &Scope) {
        let items = elements(value);
        if items.len() > 1 {
            let parts: Vec<Types> = items.iter().map(|i| self.infer(*i, scope)).collect();
            if parts.iter().any(|p| !p.is_empty()) {
                self.learned
                    .tuples
                    .entry(self.enclosing.clone())
                    .or_insert(parts);
            }
        } else {
            let types = self.infer(value, scope);
            if !types.is_empty() {
                let known = self.learned.returns.entry(self.enclosing.clone());
                add(known.or_default(), types);
            }
        }
    }

    /// `[$owner, $event] = $this->fixture();`
    fn unpack(&self, left: Node<'_>, right: Node<'_>, scope: &mut Scope) {
        let direct = elements(right);
        let parts: Vec<Types> = if direct.len() > 1 {
            direct.iter().map(|e| self.infer(*e, scope)).collect()
        } else {
            self.called(right, scope)
                .and_then(|method| self.learned.tuples.get(&method))
                .cloned()
                .unwrap_or_default()
        };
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
                "array_element_initializer" => item.named_child(0),
                _ => Some(item),
            };
            if let Some(variable) = variable.filter(|v| v.kind() == "variable_name") {
                let types = parts.get(at).cloned().unwrap_or_default();
                scope.insert(text(variable, self.src).to_string(), types);
            }
        }
    }

    /// The method or function of this file that `call` runs.
    fn called(&self, call: Node<'_>, scope: &Scope) -> Option<String> {
        if call.kind() == "function_call_expression" {
            let function = call.child_by_field_name("function")?;
            return Some(self.function(text(function, self.src)));
        }
        let method = text(call.child_by_field_name("name")?, self.src);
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
        f(self);
        self.in_closure = in_closure;
        self.class = class;
        self.enclosing = enclosing;
    }

    /// `given`: what the caller passes as the first argument, for an untyped one.
    fn closure(&mut self, node: Node<'_>, scope: &Scope, given: Types) {
        let mut inner = scope.clone();
        let params = param_types(
            &self.names,
            node.child_by_field_name("parameters"),
            "",
            self.src,
        );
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
            self.walk(body, &mut inner);
            self.in_closure = in_closure;
        }
    }

    /// Record an implicit call to a method declared in the repository.
    fn reaches(&mut self, class: &str, method: &str) {
        if let Some((declaring, _)) = self.project.method(class, method) {
            self.extra
                .push((self.enclosing.clone(), format!("{declaring}::{method}")));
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
        self.walk_arguments(node, scope, &given);
        let Some(name) = name.filter(|n| n.kind() == "name") else {
            return;
        };
        let at = name.start_position();
        let method = text(name, self.src);
        let mut targets = Vec::new();
        for t in receiver {
            for target in self.targets(t, method) {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
        let on_this = node
            .child_by_field_name("object")
            .or_else(|| node.child_by_field_name("scope"))
            .is_some_and(|n| matches!(text(n, self.src), "$this" | "self" | "static"));
        if on_this && self.unnamed.contains(method) {
            targets = vec![format!("{}::{method}", self.file)];
        }
        if !targets.is_empty() {
            self.sites
                .insert((at.row as u32 + 1, at.column as u32), targets);
        }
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
        self.reaches(class, "handle");
        for listener in self.project.listeners.get(class).into_iter().flatten() {
            self.extra.push((self.enclosing.clone(), listener.clone()));
        }
    }

    fn function_call(&mut self, node: Node<'_>, scope: &mut Scope) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if !matches!(function.kind(), "name" | "qualified_name") {
            self.walk(function, scope);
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
        let at = function.start_position();
        self.sites.insert(
            (at.row as u32 + 1, at.column as u32),
            vec![self.function(written)],
        );
        if DISPATCH.contains(&written) {
            self.dispatches_argument(node, scope);
        }
    }

    /// PHP looks in the namespace, then globally. One that is not in the repository
    /// is written `\name`, which no method can be confused with.
    fn function(&self, written: &str) -> String {
        let bare = written.trim_start_matches('\\');
        [
            self.names.in_namespace(bare),
            self.names.class(bare),
            bare.to_string(),
        ]
        .into_iter()
        .find(|f| self.project.functions.contains_key(f))
        .unwrap_or_else(|| format!("\\{bare}"))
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
            _ if is_name(written) => vec![Type::new(self.names.class(written))],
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
            let mut out = a.map(infer).unwrap_or_default();
            add(&mut out, b.map(infer).unwrap_or_default());
            out
        };
        match node.kind() {
            "variable_name" => match text(node, self.src) {
                "$this" => self.this(),
                name => scope.get(name).cloned().unwrap_or_default(),
            },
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
                let mut out = Vec::new();
                for arm in field("body").map(children).unwrap_or_default() {
                    let value = arm.child_by_field_name("return_expression");
                    add(&mut out, value.map(infer).unwrap_or_default());
                }
                out
            }
            "object_creation_expression" => match node.named_child(0) {
                Some(n) if matches!(n.kind(), "name" | "qualified_name") => {
                    self.named(text(n, self.src))
                }
                Some(n) if n.kind() == "anonymous_class" => child(n, "base_clause")
                    .and_then(|b| b.named_child(0))
                    .map(|p| self.named(text(p, self.src)))
                    .unwrap_or_default(),
                _ => Vec::new(),
            },
            "array_creation_expression" => {
                let first = node
                    .named_child(0)
                    .filter(|i| i.named_child_count() == 1)
                    .and_then(|i| i.named_child(0));
                first
                    .map(infer)
                    .unwrap_or_default()
                    .iter()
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
                on.iter().filter_map(Type::element).collect()
            }
            "member_access_expression" | "nullsafe_member_access_expression" => {
                let Some(name) = field("name").map(|n| text(n, self.src)) else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                for t in field("object").map(infer).unwrap_or_default() {
                    add(&mut out, self.member(&t, name));
                }
                if out.is_empty() && field("object").map(|o| text(o, self.src)) == Some("$this") {
                    let key = (self.owner(), name.to_string());
                    out = self.learned.props.get(&key).cloned().unwrap_or_default();
                }
                out
            }
            "scoped_property_access_expression" => {
                let Some(name) = field("name").map(|n| text(n, self.src)) else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                for t in field("scope")
                    .map(|s| self.class_reference(s, scope))
                    .unwrap_or_default()
                {
                    add(&mut out, self.member(&t, name.trim_start_matches('$')));
                }
                out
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
                match text(function, self.src).trim_start_matches('\\') {
                    "app" | "resolve" if first.is_some() => self.made(first),
                    "app" => vec![Type::new(APPLICATION)],
                    "auth" => vec![Type::new("Illuminate\\Contracts\\Auth\\Factory")],
                    "request" if first.is_none() => vec![Type::new("Illuminate\\Http\\Request")],
                    "livewire" => self.livewire(first),
                    "now" | "today" => vec![Type::new(CARBON)],
                    "tap" | "optional" | "with" => first.map(infer).unwrap_or_default(),
                    name => {
                        let function = self.function(name);
                        let declared = self.project.functions.get(&function);
                        declared
                            .filter(|t| !t.is_empty())
                            .or_else(|| self.learned.returns.get(&function))
                            .cloned()
                            .unwrap_or_default()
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
            .map(|types| self.bound(types, on))
            .unwrap_or_default()
    }

    /// `static` in a declaration, replaced by the class it was reached through.
    fn bound(&self, types: &Types, on: &Type) -> Types {
        types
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
            .collect()
    }

    fn returned(&self, call: Node<'_>, on: &Types) -> Types {
        let Some(name) = call
            .child_by_field_name("name")
            .filter(|n| n.kind() == "name")
        else {
            return Vec::new();
        };
        let method = text(name, self.src);
        let first = arguments(call).into_iter().next();
        let mut out = Vec::new();
        for t in on {
            add(&mut out, self.returns(t, method, first));
        }
        out
    }

    fn returns(&self, on: &Type, method: &str, first: Option<Node<'_>>) -> Types {
        let class = on.class.as_str();
        if let Some((declaring, m)) = self.project.method(class, method) {
            if m.returns.is_empty() {
                let learned = self.learned.returns.get(&format!("{declaring}::{method}"));
                return learned.cloned().unwrap_or_default();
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
                _ => queried(&Type::holding(BUILDER, class), method),
            };
        }
        if on.is_query() {
            return queried(on, method);
        }
        if on.is_list() {
            return listed(on, method);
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
        let mut out = Vec::new();
        for t in on {
            let query = if self.project.is_model(&t.class) {
                Type::holding(BUILDER, &t.class)
            } else {
                t.clone()
            };
            if query.is_query() {
                match method {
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
                out.extend(query.element());
            }
        }
        out
    }

    /// The methods `method` of `on` can be.
    fn targets(&self, on: &Type, method: &str) -> Vec<String> {
        let project = self.project;
        let class = on.class.as_str();
        if class == "array" {
            return Vec::new();
        }
        if let Some((declaring, m)) = project.method(class, method) {
            let mut out = vec![format!("{declaring}::{method}")];
            if m.is_abstract {
                if let Some(bound) = self.maps.bound(class)
                    && let Some((concrete, _)) = project.method(bound, method)
                {
                    out.push(format!("{concrete}::{method}"));
                } else {
                    let found = project.implementations(class, method);
                    if found.len() <= MAX_IMPLEMENTATIONS {
                        out.extend(found);
                    }
                }
            }
            out.dedup();
            return out;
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
                    return vec![format!("{declaring}::{name}")];
                }
            }
        }
        if let Some(concrete) = self.maps.facade(class) {
            return vec![match project.method(concrete, method) {
                Some((declaring, _)) => format!("{declaring}::{method}"),
                None => format!("{concrete}::{method}"),
            }];
        }
        // Declared outside the repository. A class that is wholly inside it and lacks the
        // method was read wrongly somewhere, so say nothing.
        project
            .outside(class)
            .map(|c| format!("{c}::{method}"))
            .into_iter()
            .collect()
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
