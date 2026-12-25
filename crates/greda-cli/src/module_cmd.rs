//! `greda module` — the inside of one module of the Overview: its folders and files, or the
//! symbols of a file, and the links between them. The shape is the one of the Overview's
//! module graph, so that the app draws both with one view.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Result, ensure};
use greda_core::graph::Store;
use greda_core::layout::{ModuleEdge, ModuleGraph, ModuleNode, module_layers, module_of};
use serde_json::{Value, json};

use crate::ui_export::{LINK_EDGES, module_key};

/// More cards than this are no longer a picture.
const MAX_ITEMS: usize = 60;

pub fn run(db: &str, path: &str) -> Result<()> {
    let store = Store::open_existing(Path::new(db))?;
    println!("{}", inside(store.conn(), path)?);
    Ok(())
}

/// Name of an item, and the symbol it stands for if it is one: two symbols can share a name.
type Key = (String, i64);

struct Symbol {
    qname: String,
    label: String,
    file: String,
}

#[derive(Default)]
struct Item {
    kind: &'static str,
    name: String,
    path: String,
    symbols: usize,
    files: BTreeSet<String>,
    internal: usize,
    /// Links to other items.
    links: usize,
    /// The symbol with the most links, to open a call chain at.
    entry: Option<(usize, String, i64)>,
}

fn inside(conn: &rusqlite::Connection, path: &str) -> Result<Value> {
    let symbols: BTreeMap<i64, Symbol> = conn
        .prepare("SELECT id, qname, label, file FROM nodes WHERE file != ''")?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                Symbol {
                    qname: r.get(1)?,
                    label: r.get(2)?,
                    file: r.get(3)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let files: BTreeSet<&str> = symbols.values().map(|s| s.file.as_str()).collect();
    let levels = greda_core::layout::module_levels(files.iter().copied());
    let is_file = files.contains(path);
    let depth = path.split('/').count();
    let below = format!("{path}/");
    // The card of a module that is not cut deeper counts only its own files.
    let holds = |file: &str| {
        if is_file {
            file == path
        } else if depth <= levels {
            module_key(file, levels) == path
        } else {
            file.starts_with(&below)
        }
    };
    ensure!(
        files.iter().any(|f| holds(f)),
        "no module or file `{path}` in this index"
    );

    // The item of every symbol inside, by a key that sorts the same way each time.
    let key = |id: i64, s: &Symbol| -> Option<Key> {
        if !holds(&s.file) {
            None
        } else if is_file {
            (s.label != "File").then(|| (s.qname.clone(), id))
        } else {
            let rest = s.file.strip_prefix(&below).unwrap_or(&s.file);
            Some((rest.split('/').next().unwrap_or(rest).to_string(), 0))
        }
    };
    let item_of: BTreeMap<i64, Key> = symbols
        .iter()
        .filter_map(|(&id, s)| Some((id, key(id, s)?)))
        .collect();

    let outside = |file: &str| {
        if is_file {
            file.to_string()
        } else {
            match module_of(file, levels.max(depth)) {
                top if top.is_empty() => "(root)".to_string(),
                module => module,
            }
        }
    };
    let mut links: BTreeMap<(&Key, &Key), usize> = BTreeMap::new();
    let mut internal: BTreeMap<&Key, usize> = BTreeMap::new();
    let mut degree: BTreeMap<i64, usize> = BTreeMap::new();
    let mut uses: BTreeMap<String, usize> = BTreeMap::new();
    let mut used_by: BTreeMap<String, usize> = BTreeMap::new();
    let mut stmt = conn.prepare(&format!(
        "SELECT src, dst FROM edges WHERE edge_type IN ({LINK_EDGES})"
    ))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let (src, dst): (i64, i64) = (row.get(0)?, row.get(1)?);
        let (Some(from), Some(to)) = (symbols.get(&src), symbols.get(&dst)) else {
            continue;
        };
        match (holds(&from.file), holds(&to.file)) {
            (true, true) => {
                let (Some(a), Some(b)) = (item_of.get(&src), item_of.get(&dst)) else {
                    continue;
                };
                if a == b {
                    *internal.entry(a).or_default() += 1;
                } else {
                    *links.entry((a, b)).or_default() += 1;
                }
            }
            (true, false) => *uses.entry(outside(&to.file)).or_default() += 1,
            (false, true) => *used_by.entry(outside(&from.file)).or_default() += 1,
            (false, false) => continue,
        }
        *degree.entry(src).or_default() += 1;
        *degree.entry(dst).or_default() += 1;
    }

    let mut items: BTreeMap<&Key, Item> = BTreeMap::new();
    for (id, key) in &item_of {
        let s = &symbols[id];
        let item = items.entry(key).or_insert_with(|| {
            let (kind, name, path) = if is_file {
                let name = match s.label.as_str() {
                    "Route" => s.qname.as_str(),
                    _ => {
                        let local = greda_core::trace::local_name(&s.qname);
                        local.rsplit('\\').next().unwrap_or(local)
                    }
                };
                ("symbol", name.to_string(), s.qname.clone())
            } else {
                let full = if path == "(root)" {
                    key.0.clone()
                } else {
                    format!("{below}{}", key.0)
                };
                let kind = if s.file == full { "file" } else { "folder" };
                (kind, key.0.clone(), full)
            };
            Item {
                kind,
                name,
                path,
                ..Item::default()
            }
        });
        item.symbols += 1;
        item.files.insert(s.file.clone());
        if s.label != "File" {
            let mine = (degree.get(id).copied().unwrap_or(0), &s.qname);
            let better = item.entry.as_ref().is_none_or(|(most, qname, _)| {
                mine.0 > *most || (mine.0 == *most && mine.1 < qname)
            });
            if better {
                item.entry = Some((mine.0, mine.1.clone(), *id));
            }
        }
    }
    // Two classes in one file can have methods of the same name.
    let mut same_name: BTreeMap<String, usize> = BTreeMap::new();
    for item in items.values() {
        *same_name.entry(item.name.clone()).or_default() += 1;
    }
    for item in items.values_mut().filter(|i| same_name[&i.name] > 1) {
        // `App\One::go` in PHP, `One.go` in Python and TypeScript.
        let class_at = item.path.strip_suffix(&item.name).and_then(|owner| {
            let class = owner.trim_end_matches([':', '.']);
            let start = class.rfind(['\\', ':', '.']).map_or(0, |i| i + 1);
            (class.len() < owner.len()).then_some(start)
        });
        if let Some(start) = class_at {
            item.name = item.path[start..].to_string();
        }
    }
    for (key, n) in internal {
        items.get_mut(key).expect("an item").internal = n;
    }
    for ((a, b), n) in &links {
        items.get_mut(a).expect("an item").links += n;
        items.get_mut(b).expect("an item").links += n;
    }

    let mut ranked: Vec<(&Key, Item)> = items.into_iter().collect();
    ranked.sort_by(|a, b| {
        (b.1.links, b.1.symbols)
            .cmp(&(a.1.links, a.1.symbols))
            .then(a.0.cmp(b.0))
    });
    let overflow = ranked.len().saturating_sub(MAX_ITEMS);
    ranked.truncate(MAX_ITEMS);
    let index: BTreeMap<&Key, i64> = ranked
        .iter()
        .enumerate()
        .map(|(i, (key, _))| (*key, i as i64))
        .collect();
    let graph = ModuleGraph {
        nodes: index.values().map(|&id| ModuleNode { id }).collect(),
        edges: links
            .iter()
            .filter_map(|((a, b), &n)| {
                Some(ModuleEdge {
                    from: *index.get(a)?,
                    to: *index.get(b)?,
                    weight: n as f64,
                })
            })
            .collect(),
    };
    let mut rows: BTreeMap<i64, _> = module_layers(&graph)
        .into_iter()
        .map(|r| (r.id, r))
        .collect();
    // Items without a link get a row of their own at the bottom.
    let linked: BTreeSet<i64> = graph.edges.iter().flat_map(|e| [e.from, e.to]).collect();
    if linked.len() < rows.len() {
        for id in &linked {
            rows.get_mut(id).expect("an item").layer += 1;
        }
    }

    let by_weight = |others: BTreeMap<String, usize>| -> Vec<Value> {
        let mut list: Vec<_> = others.into_iter().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        list.into_iter()
            .map(|(name, weight)| json!({ "name": name, "weight": weight }))
            .collect()
    };
    let modules: Vec<Value> = ranked
        .iter()
        .enumerate()
        .map(|(i, (key, item))| {
            let kind = if is_file {
                symbols[&key.1].label.to_lowercase()
            } else {
                item.kind.to_string()
            };
            json!({
                "id": i,
                "name": item.name,
                "kind": kind,
                "path": item.path,
                "symbols": item.symbols,
                "files": item.files.len(),
                "internal_calls": item.internal,
                "entry": item.entry.as_ref().map(|(_, qname, _)| qname),
                "entry_id": item.entry.as_ref().map(|(_, _, id)| id),
                "layer": rows[&(i as i64)].layer,
                "order": rows[&(i as i64)].order,
            })
        })
        .collect();
    let edges: Vec<Value> = graph
        .edges
        .iter()
        .map(|e| json!({ "from": e.from, "to": e.to, "weight": e.weight as u64 }))
        .collect();
    Ok(json!({
        "modules": modules,
        "edges": edges,
        "overflow": overflow,
        "uses": by_weight(uses),
        "used_by": by_weight(used_by),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(files: &[(&str, &str)]) -> Store {
        let repo = tempfile::tempdir().unwrap();
        for (file, src) in files {
            let path = repo.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, src).unwrap();
        }
        let mut store = Store::open_in_memory().unwrap();
        greda_core::index::index_project(repo.path(), &mut store).unwrap();
        greda_semantics::framework::resolve_framework(repo.path(), &store).unwrap();
        store
    }

    fn names(graph: &Value) -> Vec<(String, String)> {
        let mut all: Vec<_> = graph["modules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                let text = |k: &str| m[k].as_str().unwrap().to_string();
                (text("kind"), text("name"))
            })
            .collect();
        all.sort();
        all
    }

    /// The links as `from > to`.
    fn arrows(graph: &Value) -> Vec<String> {
        let name = |id: &Value| {
            graph["modules"][id.as_u64().unwrap() as usize]["name"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let mut all: Vec<_> = graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| format!("{} > {}", name(&e["from"]), name(&e["to"])))
            .collect();
        all.sort();
        all
    }

    fn shop() -> Store {
        index(&[
            (
                "app/Services/Billing/Invoice.php",
                "<?php namespace App\\Services\\Billing; use App\\Models\\Song; class Invoice { function total() { return $this->sum(); } function sum() {} }",
            ),
            (
                "app/Services/Cart.php",
                "<?php namespace App\\Services; use App\\Services\\Billing\\Invoice; class Cart {}",
            ),
            (
                "app/ServicesOld/Gone.php",
                "<?php namespace App\\ServicesOld; use App\\Services\\Cart; class Gone {}",
            ),
            (
                "app/Models/Song.php",
                "<?php namespace App\\Models; class Song {}",
            ),
            ("app/helpers.php", "<?php function money() {}"),
            ("index.php", "<?php use App\\Services\\Cart;"),
        ])
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn a_module_shows_its_folders_and_files() {
        let store = shop();
        let graph = inside(store.conn(), "app/Services").unwrap();
        assert_eq!(
            names(&graph),
            pairs(&[("file", "Cart.php"), ("folder", "Billing")])
        );
        assert_eq!(arrows(&graph), ["Cart.php > Billing"]);
        assert_eq!(
            graph["uses"],
            json!([{ "name": "app/Models", "weight": 1 }])
        );
        assert_eq!(
            graph["used_by"],
            json!([{ "name": "(root)", "weight": 1 }, { "name": "app/ServicesOld", "weight": 1 }])
        );
    }

    #[test]
    fn a_shallow_module_holds_only_its_own_files() {
        let store = shop();
        let graph = inside(store.conn(), "app").unwrap();
        assert_eq!(names(&graph), pairs(&[("file", "helpers.php")]));
        assert_eq!(graph["modules"][0]["path"], "app/helpers.php");
        let root = inside(store.conn(), "(root)").unwrap();
        assert_eq!(names(&root), pairs(&[("file", "index.php")]));
        assert_eq!(root["modules"][0]["path"], "index.php");
        assert!(inside(store.conn(), "app/Service").is_err());
    }

    #[test]
    fn a_file_shows_its_symbols() {
        let store = shop();
        let graph = inside(store.conn(), "app/Services/Billing/Invoice.php").unwrap();
        assert_eq!(
            names(&graph),
            pairs(&[("class", "Invoice"), ("method", "sum"), ("method", "total")])
        );
        assert_eq!(arrows(&graph), ["total > sum"]);
        assert_eq!(
            graph["used_by"],
            json!([{ "name": "app/Services/Cart.php", "weight": 1 }])
        );
    }

    #[test]
    fn equal_names_are_told_apart() {
        let store = index(&[
            ("a.py", "def main():\n    pass\n"),
            ("b.py", "def main():\n    pass\n"),
            (
                "c.php",
                "<?php class One { function go() {} } class Two { function go() {} }",
            ),
            (
                "d.py",
                "class One:\n    def go(self):\n        pass\n\nclass Two:\n    def go(self):\n        pass\n",
            ),
            ("e.ts", "class One { go() {} }\nclass Two { go() {} }\n"),
        ]);
        let names = names(&inside(store.conn(), "c.php").unwrap());
        assert!(names.contains(&("method".into(), "One::go".into())));
        assert!(names.contains(&("method".into(), "Two::go".into())));
        for file in ["d.py", "e.ts"] {
            let graph = inside(store.conn(), file).unwrap();
            let mut names: Vec<_> = graph["modules"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["name"].as_str().unwrap())
                .collect();
            names.sort();
            assert_eq!(names, ["One", "One.go", "Two", "Two.go"], "{file}");
        }

        for file in ["a.py", "b.py"] {
            let graph = inside(store.conn(), file).unwrap();
            let id = graph["modules"][0]["entry_id"].as_i64();
            assert!(id.is_some());
            let root = crate::ui_export::root_node(store.conn(), "main", id).unwrap();
            let of: String = store
                .conn()
                .query_row("SELECT file FROM nodes WHERE id = ?1", [root], |r| r.get(0))
                .unwrap();
            assert_eq!(of, file);
            let root = |name: &str, id| crate::ui_export::root_node(store.conn(), name, id);
            assert_eq!(root(&format!("{file}::main"), None).unwrap(), id.unwrap());
        }
        let shared = crate::ui_export::root_node(store.conn(), "main", None).unwrap_err();
        assert!(shared.to_string().contains("b.py::main"), "{shared}");
    }

    #[test]
    fn a_file_without_symbols_still_shows_its_links() {
        let store = shop();
        let graph = inside(store.conn(), "index.php").unwrap();
        assert_eq!(graph["modules"], json!([]));
        assert_eq!(
            graph["uses"],
            json!([{ "name": "app/Services/Cart.php", "weight": 1 }])
        );
    }

    #[test]
    fn a_large_module_keeps_the_most_linked_items() {
        let mut files: Vec<(String, String)> = (0..70)
            .map(|i| {
                (
                    format!("app/Many/A{i:02}.php"),
                    format!("<?php namespace App\\Many; class A{i:02} {{}}"),
                )
            })
            .collect();
        files.push((
            "app/Many/Z.php".into(),
            "<?php namespace App\\Many; use App\\Many\\A69; class Z {}".into(),
        ));
        files.push(("lib/Other/B.php".into(), "<?php class B {}".into()));
        for i in 0..40 {
            files.push((
                format!("lib/More/C{i}.php"),
                format!("<?php class C{i} {{}}"),
            ));
        }
        let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
        let store = index(&files);
        let graph = inside(store.conn(), "app/Many").unwrap();
        assert_eq!(graph["modules"].as_array().unwrap().len(), MAX_ITEMS);
        assert_eq!(graph["overflow"], 11);
        assert_eq!(arrows(&graph), ["Z.php > A69.php"]);
        let layers = [0, 1, 2].map(|i| graph["modules"][i]["layer"].as_u64());
        assert_eq!(layers, [Some(1), Some(2), Some(0)]);
        assert_eq!(graph, inside(store.conn(), "app/Many").unwrap());
    }
}
