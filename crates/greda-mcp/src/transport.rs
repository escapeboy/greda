//! Transports: stdio (spawned per CLI-agent session) and Streamable HTTP (the
//! daemon). Both serve the same [`GredaServer`].
//!
//! ADR-0006: the HTTP transport is **loopback only** — bound literally to
//! `127.0.0.1:7749`, with no `0.0.0.0` and no LAN option — and its Bearer token
//! comes from the OS keystore, never a dotfile.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{Method, StatusCode, header::AUTHORIZATION};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use rmcp::ServiceExt;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::keystore::TokenStore;
use crate::protocol;
use crate::server::GredaServer;

/// The single loopback address the HTTP daemon binds. Not configurable by
/// design (ADR-0006).
pub const HTTP_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 7749);

/// The MCP endpoint path on the daemon.
pub const HTTP_PATH: &str = "/mcp";

/// The trace ingestion path on the daemon.
pub const TRACES_PATH: &str = "/traces";

/// Errors from starting a transport.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// A network / IO failure binding or serving.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The MCP handshake / serve loop failed.
    #[error("serve: {0}")]
    Serve(String),
    /// The keystore could not provide the bearer token.
    #[error(transparent)]
    Keystore(#[from] crate::keystore::KeystoreError),
}

/// Serve the MCP protocol over stdio until the peer disconnects, in whichever
/// format the client speaks.
///
/// The first message decides the route, because it is exactly the message the
/// two formats disagree about: a 2025-11-25 client opens with `initialize`,
/// while a 2026-07-28 client has no handshake to open with (SEP-2575) and
/// instead carries its version in `params._meta` — or asks `server/discover`.
/// Legacy clients are handed to `rmcp` with the peeked line replayed, so that
/// path (elicitation, progress, notifications) is bit-for-bit what it was.
pub async fn serve_stdio() -> Result<(), TransportError> {
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut first = String::new();
    // Skip blank keep-alive lines to reach the first real message.
    loop {
        first.clear();
        if reader.read_line(&mut first).await? == 0 {
            return Ok(());
        }
        if !first.trim().is_empty() {
            break;
        }
    }

    let parsed = serde_json::from_str::<Value>(first.trim()).ok();
    if parsed.as_ref().is_some_and(protocol::is_stateless_request) {
        return serve_stdio_stateless(first, reader).await;
    }

    // Replay the peeked line ahead of the rest of stdin. `BufReader` may have
    // read past the newline, so the *reader* is chained — not raw stdin — or
    // the buffered remainder would be dropped.
    let replay = std::io::Cursor::new(first.into_bytes());
    let running = GredaServer::default()
        .serve((replay.chain(reader), tokio::io::stdout()))
        .await
        .map_err(|e| TransportError::Serve(e.to_string()))?;
    running
        .waiting()
        .await
        .map_err(|e| TransportError::Serve(e.to_string()))?;
    Ok(())
}

/// The stateless (2026-07-28) stdio loop: one self-contained request in, one
/// response out, no session state carried between them (SEP-2567).
async fn serve_stdio_stateless<R>(first: String, mut reader: R) -> Result<(), TransportError>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let server = GredaServer::default();
    let mut stdout = tokio::io::stdout();
    let mut line = first;
    loop {
        if !line.trim().is_empty() {
            let response = match serde_json::from_str::<Value>(line.trim()) {
                Ok(msg) => protocol::dispatch(&server, &msg),
                Err(e) => Some(protocol::error_response(
                    Value::Null,
                    protocol::INVALID_REQUEST,
                    format!("parse error: {e}"),
                    None,
                )),
            };
            // `None` is a notification — acknowledged by staying silent.
            if let Some(response) = response {
                stdout.write_all(response.to_string().as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
            }
        }
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
    }
}

/// Serve the MCP protocol over Streamable HTTP on `127.0.0.1:7749/mcp`, guarded
/// by a Bearer token read from (or provisioned into) the OS keystore.
///
/// Returns the token that was used, so the caller can print connection details.
pub async fn serve_http() -> Result<String, TransportError> {
    let token = TokenStore::open()?.get_or_create()?;
    let app = http_router(Arc::new(token.clone()));
    let listener = tokio::net::TcpListener::bind(HTTP_ADDR).await?;
    axum::serve(listener, app)
        .await
        .map_err(TransportError::Io)?;
    Ok(token)
}

/// Build the axum router: the rmcp Streamable HTTP service mounted at `/mcp`,
/// wrapped in Bearer-token authentication.
pub fn http_router(token: Arc<String>) -> axum::Router {
    let service = StreamableHttpService::new(
        || Ok(GredaServer::default()),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );
    // The rmcp service is a `tower::Service<Request<Body>>` whose boxed response
    // body is `IntoResponse`; axum mounts it directly.
    //
    // Layer order is outermost-last, so an unauthenticated request is refused
    // before the dual-format dispatcher ever parses its body.
    let server = Arc::new(GredaServer::default());
    axum::Router::new()
        .route_service(HTTP_PATH, service)
        .layer(from_fn_with_state(server.clone(), dual_format))
        .route(
            TRACES_PATH,
            post(traces)
                .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
                .with_state(server),
        )
        .layer(from_fn_with_state(token, bearer_auth))
}

#[derive(serde::Deserialize)]
struct TracesQuery {
    project: String,
}

/// `POST /traces?project=<name>`: OTLP/JSON from a collector's `otlphttp`
/// exporter (`encoding: json`). Not a tool, because agents never call it.
async fn traces(
    State(server): State<Arc<GredaServer>>,
    Query(query): Query<TracesQuery>,
    Json(body): Json<Value>,
) -> Response {
    let done = tokio::task::spawn_blocking(move || server.ingest_traces(&query.project, &body));
    match done.await {
        Ok(Ok(v)) if v["status"] == "not_indexed" => json_response(StatusCode::NOT_FOUND, v),
        Ok(Ok(v)) => json_response(StatusCode::OK, v),
        Ok(Err(e)) => json_response(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": e.message }),
        ),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// The largest request body the dispatcher will buffer. A `greda_query` pattern
/// is the biggest legitimate payload and is orders of magnitude under this.
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Serve a JSON-RPC value at a given HTTP status.
fn json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

/// Route each POST by the format of its body, and enforce SEP-2243 on the
/// stateless ones.
///
/// A 2026-07-28 request is answered here, statelessly — no `Mcp-Session-Id` is
/// read or issued (SEP-2567). Anything else (a legacy `initialize` handshake,
/// an SSE `GET`, a session `DELETE`) falls through to `rmcp` untouched, which is
/// what keeps 2025-11-25 clients working.
async fn dual_format(State(server): State<Arc<GredaServer>>, req: Request, next: Next) -> Response {
    if req.method() != Method::POST {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                protocol::error_response(
                    Value::Null,
                    protocol::INVALID_REQUEST,
                    "request body too large",
                    None,
                ),
            );
        }
    };

    // Anything we cannot read as a stateless request is rmcp's to answer,
    // including malformed JSON — it already emits the right JSON-RPC error.
    let Ok(msg) = serde_json::from_slice::<Value>(&bytes) else {
        return next
            .run(Request::from_parts(parts, Body::from(bytes)))
            .await;
    };
    if !protocol::is_stateless_request(&msg) {
        return next
            .run(Request::from_parts(parts, Body::from(bytes)))
            .await;
    }

    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    // SEP-2243: a load balancer may route on the header while the server acts on
    // the body. Letting the two disagree is the vulnerability, so a mismatch is
    // a 400 rather than a best-effort answer.
    if let Err(rejection) = protocol::validate_headers(&parts.headers, &msg) {
        return json_response(StatusCode::BAD_REQUEST, rejection.into_response(id));
    }
    match protocol::dispatch(&server, &msg) {
        Some(response) => json_response(StatusCode::OK, response),
        // A notification carries no response body.
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Bearer-token middleware. Rejects any request whose `Authorization` header is
/// missing or does not carry the exact keystore token.
async fn bearer_auth(
    State(expected): State<Arc<String>>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let presented = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    match presented {
        Some(tok) if constant_time_eq(tok.as_bytes(), expected.as_bytes()) => {
            Ok(next.run(req).await)
        }
        _ => Err(StatusCode::UNAUTHORIZED),
    }
}

/// Length-then-content comparison in constant time w.r.t. content, to avoid a
/// byte-by-byte early-exit timing leak on the token.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_addr_is_loopback_7749() {
        assert!(HTTP_ADDR.ip().is_loopback(), "must be loopback (ADR-0006)");
        assert_eq!(HTTP_ADDR.port(), 7749);
    }

    #[test]
    fn constant_time_eq_matches_semantics() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn router_builds() {
        // Smoke: the router assembles without panicking (service mounting +
        // body adaptation + auth layer typecheck at runtime).
        let _ = http_router(Arc::new("token".to_string()));
    }
}
