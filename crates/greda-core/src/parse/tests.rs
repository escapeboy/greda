use super::*;
use crate::model::{EdgeType, GraphOp, NodeLabel};

fn extract(lang: Language, src: &str, file: &str) -> Vec<GraphOp> {
    let ex = QueryExtractor::new(lang);
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&lang.grammar()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    ex.extract(&tree, src.as_bytes(), file)
}

fn nodes(ops: &[GraphOp]) -> Vec<&NodeRecord> {
    ops.iter()
        .filter_map(|o| match o {
            GraphOp::Node(n) => Some(n),
            GraphOp::Edge(_) => None,
        })
        .collect()
}

fn edges(ops: &[GraphOp]) -> Vec<&EdgeRecord> {
    ops.iter()
        .filter_map(|o| match o {
            GraphOp::Edge(e) => Some(e),
            GraphOp::Node(_) => None,
        })
        .collect()
}

fn has_node(ops: &[GraphOp], qname: &str, label: NodeLabel) -> bool {
    nodes(ops)
        .iter()
        .any(|n| n.qname == qname && n.label == label)
}

fn has_edge(ops: &[GraphOp], src: &str, dst: &str, ty: EdgeType) -> bool {
    edges(ops)
        .iter()
        .any(|e| e.src_qname == src && e.dst_qname == dst && e.edge_type == ty)
}

#[test]
fn all_embedded_queries_compile() {
    for lang in Language::ALL {
        // Panics if the static `.scm` fails to compile against its grammar.
        let _ = QueryExtractor::new(lang);
    }
}

#[test]
fn php_class_method_and_call() {
    let src = r#"<?php
namespace App\Services;

use App\Contracts\Payer;

class OrderService implements Payer
{
    public function recalculate(int $id): void
    {
        $this->load($id);
        helper_fn();
    }

    private function load(int $id): void {}
}
"#;
    let ops = extract(Language::Php, src, "app/OrderService.php");

    // File node + class + two methods.
    assert!(has_node(&ops, "app/OrderService.php", NodeLabel::File));
    assert!(has_node(
        &ops,
        "App\\Services\\OrderService",
        NodeLabel::Class
    ));
    assert!(has_node(
        &ops,
        "App\\Services\\OrderService::recalculate",
        NodeLabel::Method
    ));
    assert!(has_node(
        &ops,
        "App\\Services\\OrderService::load",
        NodeLabel::Method
    ));

    // File defines the class; class defines its methods.
    assert!(has_edge(
        &ops,
        "app/OrderService.php",
        "App\\Services\\OrderService",
        EdgeType::Defines
    ));
    assert!(has_edge(
        &ops,
        "App\\Services\\OrderService",
        "App\\Services\\OrderService::recalculate",
        EdgeType::DefinesMethod
    ));

    // Implements + import + call sites (callee unresolved at syntactic tier).
    assert!(has_edge(
        &ops,
        "App\\Services\\OrderService",
        "Payer",
        EdgeType::Implements
    ));
    assert!(has_edge(
        &ops,
        "app/OrderService.php",
        "App\\Contracts\\Payer",
        EdgeType::Imports
    ));
    assert!(has_edge(
        &ops,
        "App\\Services\\OrderService::recalculate",
        "load",
        EdgeType::Calls
    ));
    assert!(has_edge(
        &ops,
        "App\\Services\\OrderService::recalculate",
        "helper_fn",
        EdgeType::Calls
    ));

    // Every emitted edge is syntactic tier.
    assert!(
        edges(&ops)
            .iter()
            .all(|e| e.provenance == Provenance::Syntactic)
    );
}

#[test]
fn php_inheritance() {
    let src = r#"<?php
namespace App;
class Admin extends User {}
"#;
    let ops = extract(Language::Php, src, "app/Admin.php");
    assert!(has_node(&ops, "App\\Admin", NodeLabel::Class));
    assert!(has_edge(&ops, "App\\Admin", "User", EdgeType::Inherits));
}

#[test]
fn blade_extracts_php_regions() {
    // Blade uses the PHP grammar; the `<?php` region is extracted, the `{{ }}`
    // echo is opaque text (documented best-effort).
    let src = r#"<div>{{ $user->name() }}</div>
<?php $svc->boot(); ?>
"#;
    let ops = extract(Language::Blade, src, "resources/views/x.blade.php");
    assert!(has_node(
        &ops,
        "resources/views/x.blade.php",
        NodeLabel::File
    ));
    // The call inside the real PHP region is captured.
    assert!(edges(&ops).iter().any(|e| e.dst_qname == "boot"));
}

#[test]
fn python_class_method_and_call() {
    let src = r#"
class Repo(Base):
    def save(self, x):
        do_work()
"#;
    let ops = extract(Language::Python, src, "repo.py");
    assert!(has_node(&ops, "Repo", NodeLabel::Class));
    assert!(has_node(&ops, "Repo.save", NodeLabel::Method));
    assert!(has_edge(&ops, "Repo", "Base", EdgeType::Inherits));
    assert!(has_edge(&ops, "Repo.save", "do_work", EdgeType::Calls));
}

#[test]
fn typescript_class_and_function() {
    let src = r#"
export class Widget extends Base {
    render(): void {
        draw();
    }
}
function main() {}
"#;
    let ops = extract(Language::Typescript, src, "widget.ts");
    assert!(has_node(&ops, "Widget", NodeLabel::Class));
    assert!(has_node(&ops, "Widget.render", NodeLabel::Method));
    assert!(has_node(&ops, "main", NodeLabel::Function));
    assert!(has_edge(&ops, "Widget", "Base", EdgeType::Inherits));
    assert!(has_edge(&ops, "Widget.render", "draw", EdgeType::Calls));
}

#[test]
fn go_function_and_call() {
    let src = r#"package main

type Server struct{}

func Run() {
    setup()
}
"#;
    let ops = extract(Language::Go, src, "main.go");
    assert!(has_node(&ops, "Server", NodeLabel::Type));
    assert!(has_node(&ops, "Run", NodeLabel::Function));
    assert!(has_edge(&ops, "Run", "setup", EdgeType::Calls));
}

#[test]
fn call_sites_capture_static_receiver() {
    let src = r#"<?php
class Widget
{
    public function render(): void
    {
        View::make('widget');
        $this->helper->m();
        foo();
    }
}
"#;
    let ex = QueryExtractor::new(Language::Php);
    let sites = ex.call_sites_in(src.as_bytes(), "widget.php");

    let view_make = sites.iter().find(|cs| cs.name == "make").unwrap();
    assert_eq!(view_make.receiver.as_deref(), Some("View"));

    let helper_call = sites.iter().find(|cs| cs.name == "m").unwrap();
    assert_eq!(helper_call.receiver, None);

    let foo_call = sites.iter().find(|cs| cs.name == "foo").unwrap();
    assert_eq!(foo_call.receiver, None);
}

#[test]
fn language_detection() {
    assert_eq!(Language::from_path("a/b.php"), Some(Language::Php));
    assert_eq!(Language::from_path("a/x.blade.php"), Some(Language::Blade));
    assert_eq!(Language::from_path("a/x.tsx"), Some(Language::Tsx));
    assert_eq!(Language::from_path("a/x.ts"), Some(Language::Typescript));
    assert_eq!(Language::from_path("a/x.py"), Some(Language::Python));
    assert_eq!(Language::from_path("a/x.go"), Some(Language::Go));
    assert_eq!(Language::from_path("a/x.md"), None);
}

#[test]
fn methods_of_an_anonymous_class_belong_to_their_file() {
    let src = "<?php\nreturn new class extends Migration {\n  public function up(): void { $a?->b(); }\n};\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&Language::Php.grammar()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let extractor = QueryExtractor::new(Language::Php);
    let ops = extractor.extract(&tree, src.as_bytes(), "m/one.php");
    let named = |q: &str| {
        ops.iter()
            .any(|op| matches!(op, GraphOp::Node(n) if n.qname == q))
    };
    assert!(named("m/one.php::up") && !named("up"));
    let sites = extractor.call_sites(&tree, src.as_bytes(), "m/one.php");
    assert_eq!(sites[0].enclosing_qname, "m/one.php::up");
    assert_eq!(sites[0].name, "b");
}
