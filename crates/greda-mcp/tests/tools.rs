//! The six tools and the resources against a real repository on disk, through the
//! same entry points a client uses.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use greda_mcp::GredaServer;
use rmcp::ServiceExt;
use rmcp::model::{ResourceUpdatedNotificationParam, SubscribeRequestParams};
use serde_json::{Value, json};

struct Fixture {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    repo: PathBuf,
    server: GredaServer,
}

const CONTROLLER: &str = r#"<?php
namespace App;

class OrderController
{
    /**
     * Show one order.
     */
    public function show(int $id): string
    {
        return $this->render_total($id);
    }

    private function render_total(int $id): string
    {
        return 'total ' . $id;
    }

    public function handle() {}
}
"#;

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (data, repo) = (root.join("data"), root.join("shop"));
    let write = |rel: &str, text: &str| {
        let path = repo.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("app/OrderController.php", CONTROLLER);
    write(
        "app/Job.php",
        "<?php\nnamespace App;\nclass Job {\n    public function handle() { $c->show(1); $c->view(); }\n    public function never() {}\n}\n",
    );
    write(
        "routes/web.php",
        "<?php\nRoute::get('/orders/{id}', [OrderController::class, 'show']);\n",
    );
    let server = GredaServer::new(data.clone());
    Fixture {
        _tmp: tmp,
        data,
        repo,
        server,
    }
}

impl Fixture {
    fn try_call(&self, tool: &str, args: Value) -> Result<Value, String> {
        let args = args.as_object().cloned();
        self.server
            .call_tool_stateless(tool, args)
            .map(|r| r.structured_content.expect("structured"))
            .map_err(|e| e.message.to_string())
    }

    fn call(&self, tool: &str, args: Value) -> Value {
        self.try_call(tool, args).unwrap()
    }

    fn index(&self) {
        let mut out = self.call(
            "greda_projects",
            json!({ "action": "index", "path": self.repo }),
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        while out["status"] == "indexing" {
            assert!(Instant::now() < deadline, "{out}");
            std::thread::sleep(Duration::from_millis(50));
            out = self.call(
                "greda_projects",
                json!({ "action": "index", "path": self.repo }),
            );
        }
        assert_eq!(out["status"], "indexed", "{out}");
        assert_eq!(out["project"], "shop");
        assert_eq!(out["files"], 3);
    }

    fn resource(&self, uri: &str) -> Value {
        let result = self.server.read_resource_stateless(uri).unwrap();
        let result = serde_json::to_value(result).unwrap();
        serde_json::from_str(result["contents"][0]["text"].as_str().unwrap()).unwrap()
    }
}

fn qnames(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|v| v["qname"].as_str().unwrap())
        .collect()
}

#[test]
fn index_then_every_tool_answers() {
    let f = fixture();
    let before = f.call("greda_search", json!({ "project": "shop", "q": "x" }));
    assert_eq!(before["status"], "not_indexed");
    f.index();

    let list = f.call("greda_projects", json!({ "action": "list" }));
    assert_eq!(list["projects"][0]["name"], "shop");
    let status = f.call(
        "greda_projects",
        json!({ "action": "status", "project": "shop" }),
    );
    assert_eq!(status["status"], "indexed");
    assert!(status["provenance_histogram"]["syntactic"].as_i64() > Some(0));

    let hit = &f.call("greda_search", json!({ "project": "shop", "q": "render" }))["results"][0];
    assert_eq!(hit["qname"], "App\\OrderController::render_total");
    assert_eq!(hit["line"], 14);
    assert_eq!(
        hit["signature"],
        "private function render_total(int $id): string"
    );
    let card = f.resource(hit["resource_uri"].as_str().unwrap());
    assert_eq!(qnames(&card["callers"]), ["App\\OrderController::show"]);

    let read = f.call(
        "greda_read",
        json!({ "project": "shop", "symbol": "OrderController::show" }),
    );
    assert_eq!(read["docblock"], "/**\n* Show one order.\n*/");
    assert!(read["source"].as_str().unwrap().contains("render_total"));

    let trace = f.call(
        "greda_trace",
        json!({ "project": "shop", "mode": "callers", "symbol": "App\\OrderController::render_total", "depth": 2 }),
    );
    assert_eq!(qnames(&trace["results"]), ["App\\OrderController::show"]);
    assert_eq!(
        trace["results"][0]["calls"],
        json!([{ "line": 11, "code": "return $this->render_total($id);" }])
    );
    // `$c` in the job has no declared class.
    let trace = f.call(
        "greda_trace",
        json!({ "project": "shop", "mode": "callers", "symbol": "OrderController::show" }),
    );
    assert!(qnames(&trace["results"]).is_empty());
    assert_eq!(qnames(&trace["possible"]), ["App\\Job::handle"]);
    // A method that is gone: the calls left behind.
    let gone = f.call(
        "greda_trace",
        json!({ "project": "shop", "mode": "callers", "symbol": "OrderController::view" }),
    );
    assert!(gone["message"].as_str().unwrap().contains("not defined"));
    assert_eq!(qnames(&gone["possible"]), ["App\\Job::handle"]);
    let strict = f.call(
        "greda_trace",
        json!({ "project": "shop", "mode": "callers", "symbol": "render_total", "min_provenance": "lsp" }),
    );
    assert!(qnames(&strict["results"]).is_empty());
    let orphans = f.call(
        "greda_trace",
        json!({ "project": "shop", "mode": "orphans" }),
    );
    let orphans = qnames(&orphans["results"]);
    assert!(orphans.contains(&"App\\Job::never"), "{orphans:?}");
    assert!(!orphans.contains(&"App\\OrderController::show"));

    let arch = f.call("greda_architecture", json!({ "project": "shop" }));
    assert_eq!(arch["languages"]["Php"], 3);
    assert_eq!(arch["routes"][0]["handler"], "OrderController::show");
    assert!(!arch["clusters"].as_array().unwrap().is_empty());
    let route = f.resource(arch["routes"][0]["resource_uri"].as_str().unwrap());
    assert_eq!(route["found"], true, "{route}");
    assert_eq!(
        route["call_chain"][0]["qname"],
        "App\\OrderController::render_total"
    );

    let rows = f.call(
        "greda_query",
        json!({ "from": { "label": "Class" }, "return": ["qname"] }),
    );
    assert_eq!(rows["rows"].as_array().unwrap().len(), 2, "{rows}");
}

#[test]
fn search_honours_its_filters() {
    let f = fixture();
    f.index();
    let search = |extra: Value| {
        let mut args = json!({ "project": "shop", "q": "handle", "mode": "structural" });
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        f.try_call("greda_search", args)
    };
    let all = search(json!({})).unwrap();
    assert_eq!(all["results"].as_array().unwrap().len(), 2);
    let one = search(json!({ "limit": 1 })).unwrap();
    assert_eq!(one["results"].as_array().unwrap().len(), 1);
    let job = ["App\\Job::handle"];
    assert_eq!(
        qnames(&search(json!({ "file": "~Job" })).unwrap()["results"]),
        job
    );
    assert_eq!(
        qnames(&search(json!({ "file": "app/Job.php" })).unwrap()["results"]),
        job
    );
    let classes = search(json!({ "label": ["Class"] })).unwrap();
    assert!(qnames(&classes["results"]).is_empty());
    assert!(search(json!({ "file": "~(" })).is_err());
    assert!(search(json!({ "min_provenance": "guess" })).is_err());

    let code = search(json!({ "mode": "code", "q": "'total '" })).unwrap();
    assert_eq!(
        qnames(&code["results"]),
        ["App\\OrderController::render_total"]
    );
    assert_eq!(code["results"][0]["matches"][0]["line"], 16);
}

#[test]
fn an_ambiguous_name_returns_the_candidates() {
    let f = fixture();
    f.index();
    let out = f.call(
        "greda_read",
        json!({ "project": "shop", "symbol": "handle" }),
    );
    assert_eq!(out["ambiguous"], true);
    assert_eq!(
        qnames(&out["candidates"]),
        ["App\\Job::handle", "App\\OrderController::handle"]
    );
}

#[test]
fn delete_removes_only_the_graph() {
    let f = fixture();
    f.index();
    let victim = f.data.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    for name in ["../victim", "..", victim.to_str().unwrap(), "", "."] {
        for action in ["delete", "forget", "status"] {
            let out = f.try_call(
                "greda_projects",
                json!({ "action": action, "project": name }),
            );
            assert!(out.is_err(), "{action} {name:?}");
        }
    }
    assert!(victim.exists());

    f.call(
        "greda_projects",
        json!({ "action": "delete", "project": "shop" }),
    );
    assert!(!f.repo.join(".greda/shop.db").exists());
    assert!(f.repo.join("app/Job.php").exists());
    let list = f.call("greda_projects", json!({ "action": "list" }));
    assert_eq!(list["projects"], json!([]));
}

#[test]
fn many_changed_files_are_all_picked_up() {
    let f = fixture();
    let write = |i: usize, method: &str| {
        let text = format!("<?php\nclass C{i} {{\n    public function {method}() {{}}\n}}\n");
        std::fs::write(f.repo.join(format!("app/C{i}.php")), text).unwrap();
    };
    (0..320).for_each(|i| write(i, "old"));
    let index = json!({ "action": "index", "path": f.repo, "mode": "full" });
    let status = json!({ "action": "status", "project": "shop" });
    let settled = |ready: &dyn Fn(&Value) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let out = f.call("greda_projects", status.clone());
            if ready(&out) {
                return;
            }
            assert!(Instant::now() < deadline, "{out}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    f.call("greda_projects", index);
    settled(&|out| out["last_index"]["status"] == "indexed");

    (0..320).for_each(|i| write(i, "fresh"));
    let has = |symbol: &str| {
        f.call("greda_read", json!({ "project": "shop", "symbol": symbol }))["found"] == true
    };
    settled(&|out| out["stale_files"] == 0 && has("C319::fresh"));
    for i in 0..320 {
        assert!(has(&format!("C{i}::fresh")), "C{i}::fresh");
        assert!(!has(&format!("C{i}::old")), "C{i}::old");
    }
    let routes = f.call(
        "greda_query",
        json!({ "from": { "label": "Route" }, "return": ["qname"] }),
    );
    assert_eq!(routes["rows"].as_array().unwrap().len(), 1, "{routes}");
}

#[derive(Clone)]
struct Listener(tokio::sync::mpsc::UnboundedSender<String>);

impl rmcp::ClientHandler for Listener {
    async fn on_resource_updated(
        &self,
        params: ResourceUpdatedNotificationParam,
        _ctx: rmcp::service::NotificationContext<rmcp::RoleClient>,
    ) {
        let _ = self.0.send(params.uri);
    }
}

fn edit(path: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(from));
    std::fs::write(path, text.replace(from, to)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_reaches_the_graph_and_the_subscriber() {
    let f = fixture();
    f.index();
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let server = f.server.clone();
    tokio::spawn(async move {
        let running = server.serve(server_io).await.expect("handshake");
        let _ = running.waiting().await;
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let client = Listener(tx).serve(client_io).await.expect("connect");
    let uri = "greda://project/shop/health";
    client
        .subscribe(SubscribeRequestParams::new(uri))
        .await
        .expect("subscribe");
    // Let the catch-up refresh of a freshly watched project pass.
    tokio::time::sleep(Duration::from_secs(1)).await;
    while rx.try_recv().is_ok() {}

    edit(&f.repo.join("app/Job.php"), "never", "freshly_renamed");
    let read = |symbol: &str| f.call("greda_read", json!({ "project": "shop", "symbol": symbol }));
    // A notification may still be about the catch-up; the one for the edit follows.
    let renamed = loop {
        let updated = tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .expect("notified of the edit");
        assert_eq!(updated.as_deref(), Some(uri));
        let renamed = read("Job::freshly_renamed");
        if renamed["found"] == true {
            break renamed;
        }
    };
    assert_eq!(renamed["start_line"], 5);
    let old = read("App\\Job::never");
    assert_eq!(old["found"], false, "{old}");
}
