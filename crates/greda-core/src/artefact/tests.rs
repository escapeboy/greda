use std::path::PathBuf;

use super::*;
use crate::model::{GraphOp, NodeLabel, NodeRecord};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("greda-artefact-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        TmpDir(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn export_then_import_round_trips_node_and_edge_counts() {
    let tmp = TmpDir::new("roundtrip");
    let db_path = tmp.0.join("project.db");
    let store = Store::open(&db_path).unwrap();

    let mut w = crate::graph::GraphWriter::new();
    for i in 0..5 {
        w.apply(
            store.conn(),
            &GraphOp::Node(NodeRecord {
                qname: format!("App\\Fn{i}"),
                label: NodeLabel::Function,
                file: "src/f.php".to_string(),
                start_line: i,
                end_line: i + 1,
                content_hash: None,
            }),
        )
        .unwrap();
    }
    w.finish(store.conn()).unwrap();
    crate::search::populate_fts(store.conn()).unwrap();

    let nodes_before = store.node_count().unwrap();
    let edges_before = store.edge_count().unwrap();

    let artefact_path = tmp.0.join(".greda/graph.db.zst");
    let size = export(&store, &artefact_path, 3).unwrap();
    assert!(size > 0);
    assert!(artefact_path.exists());
    let attributes = tmp.0.join(".greda/.gitattributes");
    assert_eq!(
        std::fs::read_to_string(&attributes).unwrap(),
        "graph.db.zst binary merge=ours\n"
    );
    // The exported copy has no lingering FTS/vec tables (build-plan S6: "index-
    // stripped").
    let raw = zstd::decode_all(std::fs::File::open(&artefact_path).unwrap()).unwrap();
    let tmp_check = tmp.0.join("check.db");
    std::fs::write(&tmp_check, &raw).unwrap();
    let check_conn = Connection::open(&tmp_check).unwrap();
    let has_fts: i64 = check_conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'symbols_fts'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(has_fts, 0, "exported artefact must strip symbols_fts");

    let restored_db = tmp.0.join("restored.db");
    let restored = import(&artefact_path, &restored_db).unwrap();
    let nodes_after = restored.node_count().unwrap();
    let edges_after = restored.edge_count().unwrap();

    assert_eq!(nodes_before, nodes_after);
    assert_eq!(edges_before, edges_after);
}
