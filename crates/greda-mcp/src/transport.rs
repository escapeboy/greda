//! Transports: stdio (spawned per CLI-agent session) and Streamable HTTP (the
//! daemon). Both serve the same [`GredaServer`].
//!
//! ADR-0006: the HTTP transport is **loopback only** — bound literally to
//! `127.0.0.1:7749`, with no `0.0.0.0` and no LAN option — and its Bearer token
//! comes from the OS keystore, never a dotfile.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header::AUTHORIZATION};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;
use rmcp::ServiceExt;
use rmcp::transport::stdio;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::keystore::TokenStore;
use crate::server::GredaServer;

/// The single loopback address the HTTP daemon binds. Not configurable by
/// design (ADR-0006).
pub const HTTP_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 7749);

/// The MCP endpoint path on the daemon.
pub const HTTP_PATH: &str = "/mcp";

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

/// Serve the MCP protocol over stdio until the peer disconnects.
pub async fn serve_stdio() -> Result<(), TransportError> {
    let running = GredaServer::default()
        .serve(stdio())
        .await
        .map_err(|e| TransportError::Serve(e.to_string()))?;
    running
        .waiting()
        .await
        .map_err(|e| TransportError::Serve(e.to_string()))?;
    Ok(())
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
    axum::Router::new()
        .route_service(HTTP_PATH, service)
        .layer(from_fn_with_state(token, bearer_auth))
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
