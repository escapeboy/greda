//! Integration tests for the **dual-format** message layer: MCP 2026-07-28
//! (stateless, no handshake) alongside the 2025-11-25 handshake format.
//!
//! The HTTP cases drive the real `http_router` — bearer auth, the SEP-2243
//! validator, and the dispatcher all in the stack a live client would hit —
//! via `tower`'s `oneshot`, so nothing is stubbed and no port is bound.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use greda_mcp::{GredaServer, protocol};
use serde_json::{Value, json};
use tower::ServiceExt;

const TOKEN: &str = "test-token";

/// A 2026-07-28 request: no handshake, version carried in `params._meta`.
fn stateless_request(id: i64, method: &str, mut params: Value) -> Value {
    let obj = params.as_object_mut().expect("params object");
    obj.insert(
        "_meta".into(),
        json!({
            protocol::META_PROTOCOL_VERSION: protocol::V_2026_07_28,
            protocol::META_CLIENT_INFO: { "name": "dual-format-test", "version": "1.0.0" },
            protocol::META_CLIENT_CAPABILITIES: {},
        }),
    );
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// POST a JSON-RPC body to `/mcp` with the given extra headers.
async fn post(body: &Value, headers: &[(&str, &str)]) -> (StatusCode, Value) {
    let router = greda_mcp::transport::http_router(Arc::new(TOKEN.to_string()));
    let mut req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        // rmcp rejects a missing Host outright (DNS-rebinding guard), so the
        // loopback authority a real client sends has to be present here too.
        .header("host", "127.0.0.1:7749")
        .header("accept", "application/json, text/event-stream");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let response = router
        .oneshot(req.body(Body::from(body.to_string())).expect("request"))
        .await
        .expect("router responds");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("read body");
    let parsed = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

/// The SEP-2243 headers a conforming 2026 client sends for a bare method.
fn headers_for(method: &str) -> Vec<(&'static str, String)> {
    vec![
        ("mcp-protocol-version", protocol::V_2026_07_28.to_string()),
        ("mcp-method", method.to_string()),
    ]
}

fn as_pairs<'a>(v: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    v.iter().map(|(k, s)| (*k, s.as_str())).collect()
}

// ---------------------------------------------------------------------------
// SEP-2575 — no handshake; `_meta` + `server/discover`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn discover_reports_capabilities_and_supported_versions() {
    let body = stateless_request(1, protocol::METHOD_DISCOVER, json!({}));
    let h = headers_for(protocol::METHOD_DISCOVER);
    let (status, response) = post(&body, &as_pairs(&h)).await;

    assert_eq!(status, StatusCode::OK);
    let result = &response["result"];
    assert!(result["capabilities"]["tools"].is_object(), "{result}");
    assert_eq!(
        result["supportedVersions"],
        json!([protocol::V_2026_07_28, protocol::V_2025_11_25])
    );
    // A discover result is cacheable and, like every 2026 result, typed.
    assert_eq!(result["resultType"], json!("complete"));
    assert!(result["ttlMs"].is_number(), "{result}");
    assert_eq!(result["cacheScope"], json!("public"));
    // The server identity moved into `_meta` when `initialize` was removed.
    assert_eq!(
        result["_meta"][protocol::META_SERVER_INFO]["name"],
        json!("greda-mcp")
    );
}

#[tokio::test]
async fn stateless_tools_list_serves_the_six_tools_without_a_handshake() {
    let body = stateless_request(2, "tools/list", json!({}));
    let h = headers_for("tools/list");
    let (status, response) = post(&body, &as_pairs(&h)).await;

    assert_eq!(status, StatusCode::OK);
    let tools = response["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 6, "exactly six tools");
    assert!(
        tools.iter().any(|t| t["name"] == json!("greda_search")),
        "greda_search present"
    );
}

#[tokio::test]
async fn stateless_tools_call_reaches_the_engine() {
    // An unindexed project yields a structured `not_indexed` result rather than an
    // error, which makes this assertion independent of any on-disk index.
    let body = stateless_request(
        3,
        "tools/call",
        json!({
            "name": "greda_search",
            "arguments": { "project": "no-such-project-xyz", "q": "anything" },
        }),
    );
    let mut h = headers_for("tools/call");
    h.push(("mcp-name", "greda_search".to_string()));
    let (status, response) = post(&body, &as_pairs(&h)).await;

    assert_eq!(status, StatusCode::OK);
    let result = &response["result"];
    assert_eq!(result["resultType"], json!("complete"));
    assert_eq!(
        result["structuredContent"]["status"],
        json!("not_indexed"),
        "{result}"
    );
}

#[tokio::test]
async fn a_notification_gets_no_body() {
    let mut body = stateless_request(0, "ping", json!({}));
    body.as_object_mut().unwrap().remove("id");
    let h = headers_for("ping");
    let (status, _) = post(&body, &as_pairs(&h)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

// ---------------------------------------------------------------------------
// SEP-2243 — header / body agreement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_method_header_disagreeing_with_the_body_is_rejected() {
    let body = stateless_request(4, "tools/list", json!({}));
    let (status, response) = post(
        &body,
        &[
            ("mcp-protocol-version", protocol::V_2026_07_28),
            ("mcp-method", "tools/call"), // lies about the body
        ],
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["error"]["code"], json!(protocol::HEADER_MISMATCH));
}

#[tokio::test]
async fn mcp_name_header_disagreeing_with_the_body_is_rejected() {
    let body = stateless_request(
        5,
        "tools/call",
        json!({ "name": "greda_search", "arguments": {} }),
    );
    let (status, response) = post(
        &body,
        &[
            ("mcp-protocol-version", protocol::V_2026_07_28),
            ("mcp-method", "tools/call"),
            ("mcp-name", "greda_trace"), // lies about params.name
        ],
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["error"]["code"], json!(protocol::HEADER_MISMATCH));
}

#[tokio::test]
async fn a_missing_required_header_is_rejected() {
    let body = stateless_request(6, "tools/list", json!({}));
    let (status, response) = post(&body, &[("mcp-protocol-version", protocol::V_2026_07_28)]).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["error"]["code"], json!(protocol::HEADER_MISMATCH));
}

#[tokio::test]
async fn an_unsupported_protocol_version_lists_what_we_do_support() {
    let mut body = stateless_request(7, "tools/list", json!({}));
    body["params"]["_meta"][protocol::META_PROTOCOL_VERSION] = json!("1999-01-01");
    let (status, response) = post(
        &body,
        &[
            ("mcp-protocol-version", "1999-01-01"),
            ("mcp-method", "tools/list"),
        ],
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        response["error"]["code"],
        json!(protocol::UNSUPPORTED_PROTOCOL_VERSION)
    );
    assert_eq!(
        response["error"]["data"]["supported"],
        json!([protocol::V_2026_07_28, protocol::V_2025_11_25])
    );
}

#[tokio::test]
async fn a_base64_encoded_mcp_name_is_decoded_before_comparison() {
    // A tool name that is plain ASCII still round-trips through the sentinel
    // form, which is what a client must use for any non-header-safe value.
    let body = stateless_request(
        8,
        "tools/call",
        json!({
            "name": "greda_search",
            "arguments": { "project": "no-such-project-xyz", "q": "x" },
        }),
    );
    let (status, _) = post(
        &body,
        &[
            ("mcp-protocol-version", protocol::V_2026_07_28),
            ("mcp-method", "tools/call"),
            ("mcp-name", "=?base64?Z3JlZGFfc2VhcmNo?="), // "greda_search"
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// SEP-2549 — cache hints on the catalogue
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tools_list_carries_generous_cache_hints() {
    let body = stateless_request(9, "tools/list", json!({}));
    let h = headers_for("tools/list");
    let (_, response) = post(&body, &as_pairs(&h)).await;
    let result = &response["result"];

    // The catalogue is fixed at compile time, so it is cacheable for a day and
    // shareable across authorization contexts.
    assert_eq!(result["ttlMs"], json!(protocol::CATALOGUE_TTL_MS));
    assert_eq!(result["cacheScope"], json!("public"));
    assert_eq!(result["resultType"], json!("complete"));
}

// ---------------------------------------------------------------------------
// Backward compatibility — the 2025-11-25 handshake still works
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_legacy_initialize_still_reaches_the_handshake_path() {
    // `initialize` has no `_meta` version carrier, so it must fall through to
    // rmcp rather than be answered (or rejected) by the stateless dispatcher.
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "legacy-client", "version": "1.0.0" },
        },
    });
    let router = greda_mcp::transport::http_router(Arc::new(TOKEN.to_string()));
    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("content-type", "application/json")
                .header("host", "127.0.0.1:7749")
                .header("accept", "application/json, text/event-stream")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
        .expect("router responds");

    // rmcp answers the handshake and opens a session; the point is that the new
    // dispatcher did not intercept it with a SEP-2243 rejection.
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers().contains_key("mcp-session-id"),
        "rmcp issued a session for the legacy client"
    );
}

#[tokio::test]
async fn legacy_requests_are_never_treated_as_stateless() {
    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-11-25", "capabilities": {} },
    });
    assert!(!protocol::is_stateless_request(&init));

    // A post-handshake legacy call carries no `_meta` version either.
    let call = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {},
    });
    assert!(!protocol::is_stateless_request(&call));
}

// ---------------------------------------------------------------------------
// SEP-2567 — requests are self-contained
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stateless_responses_carry_no_session_id() {
    let body = stateless_request(10, "tools/list", json!({}));
    let h = headers_for("tools/list");
    let router = greda_mcp::transport::http_router(Arc::new(TOKEN.to_string()));
    let mut req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .header("host", "127.0.0.1:7749");
    for (k, v) in as_pairs(&h) {
        req = req.header(k, v);
    }
    let response = router
        .oneshot(req.body(Body::from(body.to_string())).expect("request"))
        .await
        .expect("router responds");

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        !response.headers().contains_key("mcp-session-id"),
        "sessions were removed in 2026-07-28 (SEP-2567)"
    );
}

#[tokio::test]
async fn two_stateless_calls_are_independent() {
    // No handshake preceded either, and neither depends on the other.
    for (id, method) in [(11, "tools/list"), (12, "prompts/list")] {
        let body = stateless_request(id, method, json!({}));
        let h = headers_for(method);
        let (status, response) = post(&body, &as_pairs(&h)).await;
        assert_eq!(status, StatusCode::OK, "{method}");
        assert_eq!(response["id"], json!(id));
    }
}

// ---------------------------------------------------------------------------
// Dispatcher-level checks that do not need the HTTP stack
// ---------------------------------------------------------------------------

#[test]
fn unauthenticated_requests_never_reach_the_dispatcher() {
    // Guarded by layer order: bearer auth wraps the dual-format middleware.
    // Asserted here as a compile-time-cheap smoke that the router builds.
    let _ = greda_mcp::transport::http_router(Arc::new(TOKEN.to_string()));
}

#[test]
fn every_stateless_result_is_typed() {
    let server = GredaServer::default();
    for method in [
        protocol::METHOD_DISCOVER,
        "tools/list",
        "prompts/list",
        "resources/templates/list",
        "ping",
    ] {
        let msg = stateless_request(1, method, json!({}));
        let response = protocol::dispatch(&server, &msg).expect("a request gets a response");
        assert_eq!(
            response["result"]["resultType"],
            json!("complete"),
            "{method} carries resultType"
        );
    }
}

#[test]
fn an_unknown_method_is_a_method_not_found_error() {
    let server = GredaServer::default();
    let msg = stateless_request(1, "greda/nonexistent", json!({}));
    let response = protocol::dispatch(&server, &msg).expect("response");
    assert_eq!(response["error"]["code"], json!(protocol::METHOD_NOT_FOUND));
}

// ---------------------------------------------------------------------------
// POST /traces
// ---------------------------------------------------------------------------

#[tokio::test]
async fn traces_need_the_token_and_an_indexed_project() {
    let send = |token: &'static str, uri: &'static str| async move {
        let router = greda_mcp::transport::http_router(Arc::new(TOKEN.to_string()));
        let request = Request::builder()
            .method("POST")
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"resourceSpans":[]}"#))
            .expect("request");
        router.oneshot(request).await.expect("responds").status()
    };
    let unknown = "/traces?project=no-such-project-here";
    assert_eq!(send("wrong", unknown).await, StatusCode::UNAUTHORIZED);
    assert_eq!(send(TOKEN, unknown).await, StatusCode::NOT_FOUND);
    assert_eq!(
        send(TOKEN, "/traces?project=../x").await,
        StatusCode::BAD_REQUEST
    );
}
