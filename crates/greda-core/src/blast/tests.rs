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

    let reach = |edge_type, floor| {
        inbound(store.conn(), "App\\Svc::target", "target", edge_type, floor).unwrap()
    };
    assert_eq!(reach("CALLS", Provenance::Heuristic).len(), 2);
    assert!(reach("CALLS", Provenance::Lsp).is_empty());
    let tests = reach("TESTS", Provenance::Heuristic);
    let tests: Vec<_> = tests.into_iter().map(|t| t.qname).collect();
    assert_eq!(tests, ["Tests\\SvcTest::testTarget"]);
}

#[test]
fn sentence_matches_the_build_plan_shape_for_one_uncovered_symbol() {
    let symbols = vec![SymbolImpact {
        qname: "X".to_string(),
        file: "f.php".to_string(),
        inbound_calls: 14,
        covering_tests: vec![],
        ..Default::default()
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
            ..Default::default()
        },
        SymbolImpact {
            qname: "B".to_string(),
            file: "f.php".to_string(),
            inbound_calls: 5,
            covering_tests: vec!["T3".to_string()],
            ..Default::default()
        },
        SymbolImpact {
            qname: "X".to_string(),
            file: "f.php".to_string(),
            inbound_calls: 14,
            covering_tests: vec![],
            ..Default::default()
        },
    ];
    let sentence = sentence_for(&symbols);
    assert_eq!(
        sentence,
        "3 symbols changed. 2 are covered by 3 tests. `X` has no coverage at all and 14 inbound call sites."
    );
}

fn git(repo: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn an_edit_reports_every_method_it_touches_and_what_it_removed() {
    let repo = tempfile::tempdir().unwrap();
    let write = |file: &str, body: &str| std::fs::write(repo.path().join(file), body).unwrap();
    write(
        "a.php",
        "<?php\nclass A {\n    function one() {\n        $x = 1;\n        return 1;\n    }\n    function two() { return 1; }\n    function gone() {}\n}\n",
    );
    write(
        "b.php",
        "<?php\nfunction b($a) {\n    return $a->gone();\n}\n",
    );
    write("v.blade.php", "{{ $a->gone() }}\n");
    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "first"]);
    // `one` only loses a line; the change is staged.
    write(
        "a.php",
        "<?php\nclass A {\n    function one() {\n        return 1;\n    }\n    function two() { return 2; }\n    function kept() {}\n}\n",
    );
    git(repo.path(), &["add", "."]);

    let mut store = Store::open_in_memory().unwrap();
    crate::index::index_project(repo.path(), &mut store).unwrap();
    let report = compute(repo.path(), &mut store).unwrap();
    let changed: Vec<_> = report.changed_symbols.iter().map(|s| &s.qname).collect();
    assert_eq!(changed, ["A::kept", "A::one", "A::two"]);
    let [gone] = report.removed.as_slice() else {
        panic!("{:?}", report.removed);
    };
    assert_eq!((gone.qname.as_str(), gone.template_uses), ("A::gone", 1));
    assert_eq!(gone.still_called_from[0].qname, "b");
    assert_eq!(gone.still_called_from[0].calls[0].line, 3);
    assert!(report.sentence.contains("`A::gone` is gone"));
}

#[test]
fn since_covers_committed_changes_and_ignores_unindexed_files() {
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| git(repo.path(), args);
    let write = |body: &str| std::fs::write(repo.path().join("a.php"), body).unwrap();
    git(&["init", "-q"]);
    write("<?php\nclass A {\n    function one() { return 1; }\n}\n");
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    write("<?php\nclass A {\n    function one() { return 2; }\n}\n");
    std::fs::write(repo.path().join("notes.md"), "x").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "second"]);

    let mut store = Store::open_in_memory().unwrap();
    crate::index::index_project(repo.path(), &mut store).unwrap();
    let names = |r: BlastRadius| -> Vec<String> {
        r.changed_symbols.into_iter().map(|s| s.qname).collect()
    };
    let clean = compute(repo.path(), &mut store).unwrap();
    assert!(names(clean).is_empty());
    let since = compute_since(
        repo.path(),
        &mut store,
        Some("HEAD~1"),
        Provenance::Heuristic,
    )
    .unwrap();
    assert_eq!(names(since), ["A::one"]);
    assert!(
        compute_since(
            repo.path(),
            &mut store,
            Some("no-such-ref"),
            Provenance::Heuristic
        )
        .is_err()
    );
}

#[test]
fn a_file_renamed_in_git_still_shows_the_method_it_lost() {
    let repo = tempfile::tempdir().unwrap();
    let write = |file: &str, body: &str| std::fs::write(repo.path().join(file), body).unwrap();
    let class = |method: &str| {
        format!(
            "<?php\nclass A {{\n    function one() {{ return 1; }}\n    function two() {{ return 2; }}\n    function {method}() {{}}\n}}\n"
        )
    };
    write("a.php", &class("gone"));
    write(
        "b.php",
        "<?php\nfunction b($a) {\n    return $a->gone();\n}\n",
    );
    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "first"]);
    git(repo.path(), &["mv", "a.php", "moved.php"]);
    write("moved.php", &class("kept"));
    git(repo.path(), &["add", "."]);

    let mut store = Store::open_in_memory().unwrap();
    crate::index::index_project(repo.path(), &mut store).unwrap();
    let report = compute(repo.path(), &mut store).unwrap();
    let gone = report.removed.iter().find(|r| r.qname == "A::gone");
    let gone = gone.unwrap_or_else(|| panic!("{:?}", report.removed));
    assert_eq!(gone.still_called_from[0].qname, "b");
}

#[test]
fn a_test_covers_only_what_its_imports_lead_to() {
    let repo = tempfile::tempdir().unwrap();
    let write = |file: &str, body: &str| {
        let path = repo.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    let class = |name: &str, n: u8| {
        format!(
            "class {name}:\n    def total(self):\n        return {n}\n\ndef process():\n    return {n}\n"
        )
    };
    write("shop/models.py", &class("Order", 1));
    write("blog/models.py", &class("Order", 1));
    write(
        "shop/cart.py",
        "class Cart:\n    def total(self):\n        return 1\n",
    );
    write(
        "tests/test_shop.py",
        "from shop.models import Order, process\nfrom shop.cart import Cart\n\ndef test_process():\n    process()\n\ndef test_cart():\n    Cart(Order()).total()\n",
    );
    write("go.mod", "module x.org\n");
    write(
        "store/a.go",
        "package store\nfunc Open() int { return 1 }\n",
    );
    write("disk/a.go", "package disk\nfunc Open() int { return 1 }\n");
    write(
        "store/a_test.go",
        "package store\nfunc TestOpen() { Open() }\n",
    );
    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "first"]);
    write("shop/models.py", &class("Order", 2));
    write("blog/models.py", &class("Order", 2));
    write(
        "store/a.go",
        "package store\nfunc Open() int { return 2 }\n",
    );
    write("disk/a.go", "package disk\nfunc Open() int { return 2 }\n");

    let mut store = Store::open_in_memory().unwrap();
    crate::index::index_project(repo.path(), &mut store).unwrap();
    let mut found: Vec<_> = compute(repo.path(), &mut store)
        .unwrap()
        .changed_symbols
        .into_iter()
        .map(|s| {
            let calls = (s.inbound_calls, s.possible_calls);
            (s.file, s.qname, calls, s.covering_tests.join(","))
        })
        .collect();
    found.sort();
    let expected = [
        ("blog/models.py", "Order.total", (0, 1), ""),
        ("blog/models.py", "process", (0, 1), ""),
        ("disk/a.go", "Open", (0, 1), ""),
        ("shop/models.py", "Order.total", (0, 1), ""),
        ("shop/models.py", "process", (1, 0), "test_process"),
        ("store/a.go", "Open", (1, 0), "TestOpen"),
    ]
    .map(|(f, q, n, t)| (f.to_string(), q.to_string(), n, t.to_string()));
    assert_eq!(found, expected);
}

/// The tests named as covering `symbol` in `file`, and the possible ones, after a change to it.
fn tests_of(files: &[(&str, &str)], file: &str, symbol: &str) -> (Vec<String>, Vec<String>) {
    let repo = tempfile::tempdir().unwrap();
    for (name, body) in files {
        let path = repo.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "first"]);
    let path = repo.path().join(file);
    let body = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, body.replace("return 1", "return 2")).unwrap();
    let mut store = Store::open_in_memory().unwrap();
    crate::index::index_project(repo.path(), &mut store).unwrap();
    let report = compute(repo.path(), &mut store).unwrap();
    let mut changed = report.changed_symbols.into_iter();
    let found = changed.find(|s| s.qname == symbol).unwrap();
    (found.covering_tests, found.possible_tests)
}

#[test]
fn a_name_the_test_defines_itself_proves_nothing() {
    let module = ("go.mod", "module x.org\n");
    let server = "package server\nfunc New() int { return 1 }\ntype S struct{}\nfunc (s *S) check() int { return 1 }\nfunc run() int { return 1 }\nfunc (s *S) Close() int { return 1 }\n";
    let own = "package server\nfunc TestOwn(t *T) {\n\tcheck := func() int { return 3 }\n\trun := func() int { return 3 }\n\tcheck()\n\trun()\n}\nfunc TestRun(t *T) {\n\trun()\n}\n";
    let api = "package api\nimport (\n\t\"net/http/httptest\"\n\t\"x.org/server\"\n)\nfunc TestNew(t *T) { server.New() }\nfunc TestProxy(t *T) {\n\tserver := httptest.NewServer(nil)\n\tdefer server.Close()\n}\n";
    let files = [
        module,
        ("server/s.go", server),
        ("server/s_test.go", own),
        ("api/a_test.go", api),
    ];
    let of = |symbol| tests_of(&files, "server/s.go", symbol);
    let names = |n: &[&str]| n.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    assert_eq!(of("check"), (names(&[]), names(&["TestOwn"])));
    assert_eq!(of("run"), (names(&["TestRun"]), names(&["TestOwn"])));
    assert_eq!(of("Close"), (names(&[]), names(&["TestProxy"])));
    assert_eq!(of("New"), (names(&["TestNew"]), names(&[])));

    let fixture = [
        ("app/client.py", "def get(p):\n    return 1\n"),
        (
            "tests/test_a.py",
            "from app import client\n\ndef test_page(client):\n    client.get('/')\n\ndef test_get():\n    # client\n    assert client.get('client') == 1\n",
        ),
    ];
    let found = tests_of(&fixture, "app/client.py", "get");
    assert_eq!(found, (names(&["test_get"]), names(&["test_page"])));

    let package = [
        ("app/__init__.py", ""),
        ("app/redis.py", "def from_url(u):\n    return 1\n"),
        (
            "app/test_r.py",
            "import redis\n\ndef test_r():\n    redis.from_url('x')\n",
        ),
    ];
    let found = tests_of(&package, "app/redis.py", "from_url");
    assert_eq!(found, (names(&[]), names(&["test_r"])));
}

#[test]
fn a_replaced_function_is_not_covered() {
    let names = |n: &[&str]| n.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let covers = |file: &str, code: &str, test: &str, body: &str, symbol: &str| {
        tests_of(&[(file, code), (test, body)], file, symbol)
    };
    let get = "def get(p):\n    return 1\n";
    for before in [
        "app, client = make()\n\ndef test_a():\n    client.get('/')\n",
        "def setup_module():\n    global client\n    client = make()\n\ndef test_a():\n    client.get('/')\n",
        "from other import client\n\ndef test_a():\n    client.get('/')\n",
        "@patch('app.client.get')\ndef test_a(got):\n    client.get('/')\n",
        "def test_a(monkeypatch):\n    monkeypatch.setattr(client, 'get', None)\n    client.get('/')\n",
        "def test_a():\n    client.get = MagicMock()\n    client.get('/')\n",
        "x = client = make()\n\ndef test_a():\n    client.get('/')\n",
        "app, *client = make()\n\ndef test_a():\n    client.get('/')\n",
        "try:\n    app, client = make()\nexcept E:\n    pass\n\ndef test_a():\n    client.get('/')\n",
        "def f():\n    pass\n\n(app, client) = make()\n\ndef test_a():\n    client.get('/')\n",
        "with make() as client:\n    pass\n\ndef test_a():\n    client.get('/')\n",
        "for client in make():\n    pass\n\ndef test_a():\n    client.get('/')\n",
        "T = 'app.client.get'\n\n@patch(T)\ndef test_a(got):\n    client.get('/')\n",
        "@patch.multiple('app.client', get=DEFAULT)\ndef test_a(got):\n    client.get('/')\n",
    ] {
        let body = format!("from app import client\n\n{before}");
        let found = covers("app/client.py", get, "tests/test_a.py", &body, "get");
        assert_eq!(found, (names(&[]), names(&["test_a"])), "{body}");
    }
    let nested = "from app import client\n\ndef test_a(client):\n    def go():\n        client.get('/')\n    go()\n";
    let found = covers("app/client.py", get, "tests/test_a.py", nested, "get");
    assert_eq!(found.0, names(&[]));
    let real = "from app import client\nfrom mock import patch\n\n@patch('app.mail.send')\ndef test_a(sent):\n    client.get('/')\n";
    let found = covers("app/client.py", get, "tests/test_a.py", real, "get");
    assert_eq!(found.0, names(&["test_a"]));
    let other = "from app import client\n\nclient_key = 'x'\nfor x in client.items():\n    pass\nbuild(\n    1, client=3)\n\ndef test_a():\n    client.get('/')\n";
    let found = covers("app/client.py", get, "tests/test_a.py", other, "get");
    assert_eq!(found.0, names(&["test_a"]));

    let save = "export function save() { return 1 }\n";
    for (mock, sure) in [
        ("vi.mock('./api')\n", false),
        ("jest.mock<typeof import('./api')>('./api')\n", false),
        (
            "jest.mock<\n  typeof Api\n>('./api', () => make<Api>('fake'))\n",
            false,
        ),
        ("vi.mock('./mail')\n", true),
    ] {
        let body = format!(
            "import {{ save }} from './api'\n{mock}\nexport function testSave() {{\n  save()\n}}\n"
        );
        let found = covers("src/api.ts", save, "src/api.test.ts", &body, "save");
        assert_eq!(found.0 == names(&["testSave"]), sure, "{body} {found:?}");
    }

    let conftest = "import pytest\n\n@pytest.fixture(autouse=True)\ndef no_net(monkeypatch):\n    monkeypatch.setattr('app.client.get', None)\n";
    let test = "from app import client\n\ndef test_a():\n    client.get('/')\n";
    let files = [
        ("app/client.py", get),
        ("tests/conftest.py", conftest),
        ("tests/unit/test_a.py", test),
    ];
    let found = tests_of(&files, "app/client.py", "get");
    assert_eq!(found, (names(&[]), names(&["test_a"])));
}

#[test]
fn a_class_counts_what_uses_it_or_its_members() {
    let store = Store::open_in_memory().unwrap();
    node(
        &store,
        "App\\Prices",
        NodeLabel::Class,
        "app/Prices.php",
        1,
        20,
    );
    node(
        &store,
        "App\\Prices::of",
        NodeLabel::Method,
        "app/Prices.php",
        5,
        9,
    );
    node(
        &store,
        "App\\PricesList::of",
        NodeLabel::Method,
        "app/PricesList.php",
        5,
        9,
    );
    for (src, dst) in [
        ("App\\Page::show", "App\\Prices"),
        ("App\\Cart::sum", "App\\Prices::of"),
        ("App\\Prices::all", "App\\Prices::of"),
        ("App\\Other::run", "App\\PricesList::of"),
    ] {
        edge(&store, src, dst, EdgeType::Calls);
    }
    let found = inbound(
        store.conn(),
        "App\\Prices",
        "App\\Prices",
        "CALLS",
        Provenance::Heuristic,
    )
    .unwrap();
    let mut names: Vec<_> = found.iter().map(|c| c.qname.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["App\\Cart::sum", "App\\Page::show"]);
    assert!(found.iter().all(|c| c.exact));
}

#[test]
fn changed_tests_are_not_called_uncovered() {
    let change = |qname: &str, file: &str| SymbolImpact {
        qname: qname.into(),
        file: file.into(),
        ..SymbolImpact::default()
    };
    let symbols = [
        change("App\\A::run", "app/A.php"),
        change("Tests\\ATest", "tests/ATest.php"),
    ];
    assert_eq!(
        sentence_for(&symbols),
        "2 symbols changed. 0 are covered by 0 tests. 1 is test code. \
         `App\\A::run` has no coverage at all and 0 inbound call sites."
    );
}
