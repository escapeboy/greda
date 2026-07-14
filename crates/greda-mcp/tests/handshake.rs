//! Integration test: a real `initialize` handshake against [`GredaServer`].
//!
//! The server is served over one half of an in-process `tokio::io::duplex` pair
//! — the exact async-read/write transport family that backs stdio — and a stock
//! rmcp client (`()`) drives the handshake over the other half. This exercises
//! the same code path `greda serve --stdio` uses, without spawning a process or
//! touching the network.

use greda_mcp::GredaServer;
use rmcp::ServiceExt;

#[tokio::test]
async fn initialize_handshake_lists_six_annotated_tools() {
    let (server_io, client_io) = tokio::io::duplex(16 * 1024);

    // Serve the Greda handler on one end.
    let server_task = tokio::spawn(async move {
        let running = GredaServer::default()
            .serve(server_io)
            .await
            .expect("server accepts initialize");
        let _ = running.waiting().await;
    });

    // Drive the handshake from a stock client on the other end.
    let client = ().serve(client_io).await.expect("client completes the initialize handshake");

    // The handshake succeeded iff the server's info is now known to the client.
    let info = client
        .peer_info()
        .expect("server info recorded after initialize");
    assert_eq!(info.server_info.name, "greda-mcp");

    // Exactly six tools, and they serialise across the wire.
    let tools = client.list_all_tools().await.expect("tools/list");
    assert_eq!(tools.len(), 6, "exactly six tools");

    // Five of six carry readOnlyHint: true (annotations survived serialisation).
    let read_only = tools
        .iter()
        .filter(|t| {
            t.annotations
                .as_ref()
                .and_then(|a| a.read_only_hint)
                .unwrap_or(false)
        })
        .count();
    assert_eq!(read_only, 5, "five read-only tools");

    // greda_projects is the non-read-only, destructive one.
    let projects = tools
        .iter()
        .find(|t| t.name == "greda_projects")
        .expect("greda_projects present");
    let ann = projects.annotations.as_ref().expect("annotations");
    assert_eq!(ann.read_only_hint, Some(false));
    assert_eq!(ann.destructive_hint, Some(true));

    // Prompts and resource templates are registered too.
    let prompts = client.list_prompts(None).await.expect("prompts/list");
    assert_eq!(prompts.prompts.len(), 4);
    let templates = client
        .list_resource_templates(None)
        .await
        .expect("resources/templates/list");
    assert_eq!(templates.resource_templates.len(), 2);

    client.cancel().await.expect("clean client shutdown");
    let _ = server_task.await;
}
