//! Infrastructure files as `Resource` nodes (build-plan S6): Dockerfile stages,
//! Kubernetes manifests and Kustomizations, with `CONFIGURES` edges to what they
//! build on, run or include.
//!
//! A line scan, not a YAML parser. Flow-style (`{…}`) manifests and templated
//! names (Helm) are not recognised, and yield nothing. Neither does a file with a
//! Kubernetes `Secret` or a `secretGenerator` in it: whatever has a node, an agent
//! can read.

use std::collections::HashMap;

use crate::model::{EdgeRecord, EdgeType, GraphOp, NodeLabel, NodeRecord, Provenance};

/// Larger files are generated bundles.
pub const MAX_BYTES: usize = 1 << 20;
/// Longest name taken from a file. Every edge repeats the name of its source.
const MAX_NAME: usize = 256;
/// Most edges from one stage or object, and most stages or objects in one file.
const MAX_EDGES: usize = 200;
/// Most operations from one file.
const MAX_OPS: usize = 5000;

/// Whether a file of this name is read by [`extract`].
pub fn is_iac_path(path: &str) -> bool {
    is_dockerfile(path) || is_yaml(path)
}

fn is_dockerfile(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(name, "Dockerfile" | "Containerfile")
        || name.starts_with("Dockerfile.")
        || name.ends_with(".Dockerfile")
}

fn is_yaml(path: &str) -> bool {
    path.ends_with(".yaml") || path.ends_with(".yml")
}

/// Whether the text of this file must not be shown. Readers of the file check it
/// too: a secret can be added after the file was indexed.
pub fn is_withheld(src: &str, file: &str) -> bool {
    // Deliberately loose, to cover nested, quoted and flow-style spellings too.
    is_yaml(file)
        && src
            .lines()
            .any(|l| (l.contains("kind") && l.contains("Secret")) || l.contains("secretGenerator"))
}

/// The nodes and edges of one file. Empty for YAML that is not a manifest.
pub fn extract(src: &str, file: &str) -> Vec<GraphOp> {
    if src.len() > MAX_BYTES {
        return Vec::new();
    }
    let mut ops = if is_dockerfile(file) {
        dockerfile(src, file)
    } else {
        manifests(src, file)
    };
    ops.truncate(MAX_OPS);
    ops
}

/// Add an edge target once, within the limits.
fn add_target(targets: &mut Vec<String>, target: String) {
    if targets.len() < MAX_EDGES && target.len() <= MAX_NAME && !targets.contains(&target) {
        targets.push(target);
    }
}

fn node(qname: &str, label: NodeLabel, file: &str, start: usize, end: usize) -> GraphOp {
    GraphOp::Node(NodeRecord {
        qname: qname.to_string(),
        label,
        file: file.to_string(),
        start_line: start as u32,
        end_line: end as u32,
        content_hash: None,
    })
}

fn configures(src: &str, dst: String) -> GraphOp {
    GraphOp::Edge(EdgeRecord {
        src_qname: src.to_string(),
        dst_qname: dst,
        edge_type: EdgeType::Configures,
        provenance: Provenance::Syntactic,
        confidence: 1.0,
    })
}

/// One node per build stage, `<file>#<name or number>`, linked to its base and to
/// the stages and images it copies from.
fn dockerfile(src: &str, file: &str) -> Vec<GraphOp> {
    struct Stage {
        qname: String,
        start: usize,
        end: usize,
        uses: Vec<String>,
    }
    let mut stages: Vec<Stage> = Vec::new();
    // Stage names are case-insensitive; a number refers to a stage too.
    let mut names: HashMap<String, String> = HashMap::new();
    for (i, line) in src.lines().enumerate() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some(instruction) = words.first().map(|w| w.to_ascii_uppercase()) else {
            continue;
        };
        let resolve = |names: &HashMap<String, String>, reference: &str| {
            names
                .get(&reference.to_ascii_lowercase())
                .cloned()
                .unwrap_or_else(|| format!("image:{reference}"))
        };
        if instruction == "FROM" {
            let args: Vec<&str> = words[1..]
                .iter()
                .filter(|w| !w.starts_with("--"))
                .copied()
                .collect();
            let Some(base) = args.first() else { continue };
            let base = resolve(&names, base);
            let number = stages.len().to_string();
            let name = match args[1..] {
                [keyword, name, ..] if keyword.eq_ignore_ascii_case("as") => name,
                _ => number.as_str(),
            };
            if name.len() > MAX_NAME || stages.len() >= MAX_EDGES {
                break;
            }
            let qname = format!("{file}#{name}");
            names.insert(name.to_ascii_lowercase(), qname.clone());
            names.insert(number.clone(), qname.clone());
            let mut uses = Vec::new();
            add_target(&mut uses, base);
            stages.push(Stage {
                qname,
                start: i + 1,
                end: i + 1,
                uses,
            });
        } else if let Some(stage) = stages.last_mut() {
            stage.end = i + 1;
            if instruction == "COPY"
                && let Some(from) = words.iter().find_map(|w| w.strip_prefix("--from="))
            {
                add_target(&mut stage.uses, resolve(&names, from));
            }
        }
    }
    let mut out = Vec::new();
    for s in stages {
        out.push(node(&s.qname, NodeLabel::Resource, file, s.start, s.end));
        out.extend(s.uses.into_iter().map(|dst| configures(&s.qname, dst)));
    }
    out
}

/// A `File` node for the manifest, linked to a node `<file>#<Kind>/<name>` for each
/// object in it. Objects link to the images they run; a Kustomization links to the
/// manifests and Kustomizations it lists.
fn manifests(src: &str, file: &str) -> Vec<GraphOp> {
    let lines: Vec<&str> = src.lines().collect();
    if is_withheld(src, file) {
        return Vec::new();
    }
    let mut objects = Vec::new();
    let mut start = 0;
    for i in 0..=lines.len() {
        if objects.len() >= MAX_EDGES {
            break;
        }
        if i == lines.len() || lines[i].trim_end() == "---" {
            objects.extend(manifest(&lines[start..i], file, start));
            start = i + 1;
        }
    }
    if objects.is_empty() {
        return Vec::new();
    }
    let mut out = vec![node(file, NodeLabel::File, file, 1, lines.len())];
    for (qname, ops) in objects {
        out.extend(ops);
        out.push(configures(file, qname));
    }
    out
}

/// One YAML document, whose first line is line `offset + 1` of `file`.
fn manifest(lines: &[&str], file: &str, offset: usize) -> Option<(String, Vec<GraphOp>)> {
    let top = |key: &str| lines.iter().find_map(|l| value(l, key));
    let basename = file.rsplit('/').next().unwrap_or(file);
    let is_kustomization = matches!(basename, "kustomization.yaml" | "kustomization.yml");
    let kind = match top("kind") {
        Some(kind) if top("apiVersion").is_some() || is_kustomization => kind,
        None if is_kustomization => "Kustomization",
        _ => return None,
    };
    let name = block(lines, "metadata")
        .find_map(|l| value(l.trim_start(), "name"))
        .or(is_kustomization.then_some("kustomization"))?;
    if [kind, name]
        .iter()
        .any(|v| v.is_empty() || v.len() > MAX_NAME || v.contains("{{"))
    {
        return None;
    }

    let qname = format!("{file}#{kind}/{name}");
    let first = lines
        .iter()
        .position(|l| !l.trim().is_empty() && !l.starts_with('#'))?;
    let mut targets = Vec::new();
    let mut ops = vec![node(
        &qname,
        NodeLabel::Resource,
        file,
        offset + first + 1,
        offset + lines.len(),
    )];
    if kind == "Kustomization" {
        for section in ["resources", "bases", "components"] {
            for entry in block(lines, section) {
                let entry = entry.trim_start().strip_prefix("- ").map(scalar);
                if let Some(target) = entry.and_then(|e| included(file, e)) {
                    add_target(&mut targets, target);
                }
            }
        }
    } else {
        for line in lines {
            let line = line.trim_start();
            let image = value(line.strip_prefix("- ").unwrap_or(line), "image");
            if let Some(image) = image.filter(|i| !i.is_empty() && !i.contains("{{")) {
                add_target(&mut targets, format!("image:{image}"));
            }
        }
    }
    ops.extend(targets.into_iter().map(|dst| configures(&qname, dst)));
    Some((qname, ops))
}

/// The lines nested under the top-level `key`.
fn block<'a>(lines: &'a [&'a str], key: &str) -> impl Iterator<Item = &'a str> {
    let from = lines
        .iter()
        .position(|l| value(l, key) == Some(""))
        .map_or(lines.len(), |i| i + 1);
    lines[from..]
        .iter()
        .copied()
        .take_while(|l| l.trim().is_empty() || l.starts_with([' ', '-', '#']))
}

/// The value if `line` is `key: value`, not indented.
fn value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(key)?.strip_prefix(':')?;
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then(|| scalar(rest))
}

/// A YAML scalar without its comment and quotes.
fn scalar(text: &str) -> &str {
    let text = text.trim();
    for quote in ['"', '\''] {
        if let Some(rest) = text.strip_prefix(quote) {
            return rest.split(quote).next().unwrap_or(rest);
        }
    }
    if text.starts_with('#') {
        return "";
    }
    text.split(" #").next().unwrap_or(text).trim_end()
}

/// The node for an entry in a Kustomization: the manifest file, or the
/// Kustomization of the directory. `None` for remote and outside entries.
fn included(file: &str, entry: &str) -> Option<String> {
    if entry.is_empty() || entry.contains("://") || entry.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = file.split('/').collect();
    parts.pop();
    for part in entry.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if !is_yaml(entry) {
        parts.push("kustomization.yaml");
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edges(ops: &[GraphOp]) -> Vec<(&str, &str)> {
        ops.iter()
            .filter_map(|op| match op {
                GraphOp::Edge(e) => Some((e.src_qname.as_str(), e.dst_qname.as_str())),
                GraphOp::Node(_) => None,
            })
            .collect()
    }

    #[test]
    fn dockerfile_stages() {
        let src = "ARG V=1\nFROM --platform=linux/amd64 node:22 AS Assets\nRUN npm ci\n\n\
                   FROM php:8.4-fpm\nCOPY --from=assets /a /a\nCOPY --from=composer:2 /c /c\n";
        let ops = extract(src, "docker/Dockerfile");
        assert_eq!(
            edges(&ops),
            [
                ("docker/Dockerfile#Assets", "image:node:22"),
                ("docker/Dockerfile#1", "image:php:8.4-fpm"),
                ("docker/Dockerfile#1", "docker/Dockerfile#Assets"),
                ("docker/Dockerfile#1", "image:composer:2"),
            ]
        );
        let GraphOp::Node(n) = &ops[0] else {
            panic!("{ops:?}")
        };
        assert_eq!((n.start_line, n.end_line), (2, 3));
    }

    #[test]
    fn kubernetes_objects() {
        let src = "# web\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  labels:\n    app: x\n  name: \"web\" # main\n\
                   spec:\n  containers:\n    - image: shop:1\n      name: app\n---\n\
                   apiVersion: v1\nkind: Service\nmetadata:\n  name: web\n";
        let ops = extract(src, "k8s/web.yaml");
        assert_eq!(
            edges(&ops),
            [
                ("k8s/web.yaml#Deployment/web", "image:shop:1"),
                ("k8s/web.yaml", "k8s/web.yaml#Deployment/web"),
                ("k8s/web.yaml", "k8s/web.yaml#Service/web"),
            ]
        );
    }

    #[test]
    fn kustomization_includes() {
        let src = "resources:\n- ../base\n- web.yaml\n- https://example.com/x.yaml\n- ../../../out.yaml\nnamespace: a\n";
        assert_eq!(
            edges(&extract(src, "k8s/prod/kustomization.yaml")),
            [
                (
                    "k8s/prod/kustomization.yaml#Kustomization/kustomization",
                    "k8s/base/kustomization.yaml"
                ),
                (
                    "k8s/prod/kustomization.yaml#Kustomization/kustomization",
                    "k8s/prod/web.yaml"
                ),
                (
                    "k8s/prod/kustomization.yaml",
                    "k8s/prod/kustomization.yaml#Kustomization/kustomization"
                ),
            ]
        );
    }

    #[test]
    fn a_file_with_a_secret_is_left_out_entirely() {
        let service = "apiVersion: v1\nkind: Service\nmetadata:\n  name: web\n";
        assert!(!extract(service, "a.yml").is_empty());
        for secret in [
            "---\napiVersion: v1\nkind: Secret\nmetadata:\n  name: s\nstringData:\n  k: v\n",
            "---\napiVersion: v1\nkind: List\nitems:\n  - kind: \"Secret\"\n",
            "---\n{\"apiVersion\": \"v1\", \"kind\": \"Secret\", \"data\": {}}\n",
            "---\nsecretGenerator:\n- name: s\n  literals: [k=v]\n",
        ] {
            let src = format!("{service}{secret}");
            assert!(extract(&src, "a.yml").is_empty(), "{src}");
        }
    }

    #[test]
    fn output_is_bounded() {
        let copies: String = (0..20_000)
            .map(|i| format!("COPY --from=i{i} a b\n"))
            .collect();
        let ops = extract(&format!("FROM x\n{copies}"), "Dockerfile");
        assert_eq!(ops.len(), MAX_EDGES + 1);
        let ops = extract(&"FROM x\n".repeat(20_000), "Dockerfile");
        assert_eq!(ops.len(), 2 * MAX_EDGES);
        let object = "apiVersion: v1\nkind: Pod\nmetadata:\n  name: p\n---\n";
        assert_eq!(
            extract(&object.repeat(5_000), "a.yml").len(),
            2 * MAX_EDGES + 1
        );
        let long = format!("FROM x AS {}\n", "n".repeat(MAX_NAME + 1));
        assert!(extract(&long, "Dockerfile").is_empty());
        let large = format!("{object}{}", " ".repeat(MAX_BYTES));
        assert!(extract(&large, "a.yml").is_empty());
    }

    #[test]
    fn other_yaml_and_templates_yield_nothing() {
        for src in [
            "",
            "services:\n  web:\n    image: x\n",
            "kind: thing\nmetadata:\n  name: x\n",
            "apiVersion: v1\nkind: Service\nmetadata:\n  name: {{ .Release.Name }}\n",
        ] {
            assert!(extract(src, "a.yml").is_empty(), "{src}");
        }
    }
}
