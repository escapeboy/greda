use super::*;
use crate::graph::Store;
use crate::model::{EdgeRecord, EdgeType, GraphOp, NodeLabel, NodeRecord, Provenance};

fn node(store: &Store, qname: &str, label: NodeLabel, file: &str, start: u32, end: u32) {
    let mut w = crate::graph::GraphWriter::new();
    w.apply(
        store.conn(),
        &GraphOp::Node(NodeRecord {
            qname: qname.to_string(),
            label,
            file: file.to_string(),
            start_line: start,
            end_line: end,
            content_hash: None,
        }),
    )
    .unwrap();
    w.finish(store.conn()).unwrap();
}

fn edge(store: &Store, src: &str, dst: &str, edge_type: EdgeType) {
    let mut w = crate::graph::GraphWriter::new();
    w.apply(
        store.conn(),
        &GraphOp::Edge(EdgeRecord {
            src_qname: src.to_string(),
            dst_qname: dst.to_string(),
            edge_type,
            provenance: Provenance::Syntactic,
            confidence: 1.0,
        }),
    )
    .unwrap();
    w.finish(store.conn()).unwrap();
}

#[test]
fn symbols_touching_overlap_finds_the_right_definition() {
    let store = Store::open_in_memory().unwrap();
    node(
        &store,
        "App\\Svc::a",
        NodeLabel::Method,
        "src/Svc.php",
        10,
        20,
    );
    node(
        &store,
        "App\\Svc::b",
        NodeLabel::Method,
        "src/Svc.php",
        21,
        30,
    );

    // A one-line edit at line 15 falls inside `a`, not `b`.
    let hits = symbols_touching(store.conn(), &[("src/Svc.php".to_string(), 15, 15)]).unwrap();
    assert_eq!(
        hits,
        vec![("App\\Svc::a".to_string(), "src/Svc.php".to_string())]
    );
}

#[test]
fn local_name_strips_class_qualification() {
    assert_eq!(local_name("App\\Services\\Svc::target"), "target");
    assert_eq!(local_name("foo"), "foo");
    assert_eq!(local_name("pkg.Class.method"), "method");
}

#[test]
fn covered_symbol_reports_inbound_calls_and_covering_tests() {
    // `queries/php.scm` captures call sites by BARE name (no receiver), so real
    // `CALLS` edges land on the unqualified name — this fixture mirrors that.
    let store = Store::open_in_memory().unwrap();
    node(
        &store,
        "App\\Svc::target",
        NodeLabel::Method,
        "src/Svc.php",
        1,
        5,
    );
    node(
        &store,
        "App\\Caller::run",
        NodeLabel::Method,
        "src/Caller.php",
        1,
        5,
    );
    node(
        &store,
        "Tests\\SvcTest::testTarget",
        NodeLabel::Method,
        "tests/SvcTest.php",
        1,
        5,
    );
    edge(&store, "App\\Caller::run", "target", EdgeType::Calls);
    edge(
        &store,
        "Tests\\SvcTest::testTarget",
        "target",
        EdgeType::Calls,
    );
    // The heuristic pass a real index run performs (build-plan S6).
    crate::graph::derive_test_edges(store.conn()).unwrap();

    let inbound =
        count_distinct_inbound(store.conn(), local_name("App\\Svc::target"), "CALLS").unwrap();
    assert_eq!(inbound, 2);
    let tests = distinct_inbound(store.conn(), local_name("App\\Svc::target"), "TESTS").unwrap();
    assert_eq!(tests, vec!["Tests\\SvcTest::testTarget".to_string()]);
}

#[test]
fn sentence_matches_the_build_plan_shape_for_one_uncovered_symbol() {
    let symbols = vec![SymbolImpact {
        qname: "X".to_string(),
        file: "f.php".to_string(),
        inbound_calls: 14,
        covering_tests: vec![],
    }];
    let sentence = sentence_for(&symbols);
    assert_eq!(
        sentence,
        "1 symbol changed. 0 are covered by 0 tests. `X` has no coverage at all and 14 inbound call sites."
    );
}

#[test]
fn sentence_reports_covered_and_uncovered_together() {
    let symbols = vec![
        SymbolImpact {
            qname: "A".to_string(),
            file: "f.php".to_string(),
            inbound_calls: 3,
            covering_tests: vec!["T1".to_string(), "T2".to_string()],
        },
        SymbolImpact {
            qname: "B".to_string(),
            file: "f.php".to_string(),
            inbound_calls: 5,
            covering_tests: vec!["T3".to_string()],
        },
        SymbolImpact {
            qname: "X".to_string(),
            file: "f.php".to_string(),
            inbound_calls: 14,
            covering_tests: vec![],
        },
    ];
    let sentence = sentence_for(&symbols);
    assert_eq!(
        sentence,
        "3 symbols changed. 2 are covered by 3 tests. `X` has no coverage at all and 14 inbound call sites."
    );
}
