//! MCP resources — the addressable, cacheable half of the surface
//! (mcp-surface.md). `greda_search` results embed a `resource_uri` so an agent
//! reads N resources directly instead of making N `get_code_snippet` calls.

use rmcp::model::{Resource, ResourceContents, ResourceTemplate};

/// URI scheme prefix for all Greda resources.
pub const SCHEME: &str = "greda://project/";

/// Build the `greda://project/{name}/architecture` URI.
pub fn architecture_uri(project: &str) -> String {
    format!("{SCHEME}{}/architecture", encode(project))
}

/// Build the `greda://project/{name}/health` URI.
pub fn health_uri(project: &str) -> String {
    format!("{SCHEME}{}/health", encode(project))
}

/// Build the `greda://project/{name}/symbol/{qname}` URI.
pub fn symbol_uri(project: &str, qname: &str) -> String {
    format!("{SCHEME}{}/symbol/{}", encode(project), encode(qname))
}

/// Build the `greda://project/{name}/route/{method}/{path}` URI.
pub fn route_uri(project: &str, method: &str, path: &str) -> String {
    let path = path.trim_start_matches('/');
    format!(
        "{SCHEME}{}/route/{method}/{}",
        encode(project),
        encode(path)
    )
}

/// Percent-encode what a URI may not carry as is: `\\` in PHP names, `{}` in
/// route parameters, spaces.
pub fn encode(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~:/@$!*,;=()'+&".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Inverse of [`encode`]. A stray `%` stays as it is.
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = (bytes[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(byte.unwrap_or(bytes[i]));
        i += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The concrete, listable resources for a known project.
///
/// The `symbol/{qname}` and `route/{method}/{path}` families are templated (one
/// per symbol/route) and surfaced through `resources/templates/list` +
/// `greda_search` result links rather than an exhaustive list.
pub fn project_resources(project: &str) -> Vec<Resource> {
    vec![
        Resource::new(architecture_uri(project), format!("{project} architecture"))
            .with_description("Languages, packages, entry points, routes, hotspots, clusters.")
            .with_mime_type("application/json"),
        Resource::new(health_uri(project), format!("{project} health"))
            .with_description(
                "Index freshness, node/edge counts, provenance histogram, encoder backend.",
            )
            .with_mime_type("application/json"),
    ]
}

/// The templated resource families, served by both the legacy handler and the
/// stateless 2026-07-28 dispatcher — one definition, so the two cannot drift.
pub fn all_templates() -> Vec<ResourceTemplate> {
    vec![
        ResourceTemplate::new("greda://project/{name}/symbol/{qname}", "symbol card")
            .with_title("Symbol card")
            .with_description("Signature, resolved types, body, callers, callees for one symbol.")
            .with_mime_type("application/json"),
        ResourceTemplate::new(
            "greda://project/{name}/route/{method}/{path}",
            "route chain",
        )
        .with_title("Route chain")
        .with_description("Route → handler → call chain, pre-rendered.")
        .with_mime_type("application/json"),
    ]
}

/// A parsed `greda://` resource URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceUri {
    /// `greda://project/{name}/architecture`
    Architecture { project: String },
    /// `greda://project/{name}/health`
    Health { project: String },
    /// `greda://project/{name}/symbol/{qname}`
    Symbol { project: String, qname: String },
    /// `greda://project/{name}/route/{method}/{path}`
    Route {
        project: String,
        method: String,
        path: String,
    },
}

impl ResourceUri {
    /// The project name this URI addresses.
    pub fn project(&self) -> &str {
        match self {
            ResourceUri::Architecture { project }
            | ResourceUri::Health { project }
            | ResourceUri::Symbol { project, .. }
            | ResourceUri::Route { project, .. } => project,
        }
    }
}

/// Parse a `greda://project/...` URI into its typed form.
pub fn parse_uri(uri: &str) -> Option<ResourceUri> {
    let rest = uri.strip_prefix(SCHEME)?;
    let (project, tail) = rest.split_once('/')?;
    if project.is_empty() {
        return None;
    }
    let project = decode(project);
    match tail {
        "architecture" => Some(ResourceUri::Architecture { project }),
        "health" => Some(ResourceUri::Health { project }),
        _ => {
            if let Some(qname) = tail.strip_prefix("symbol/") {
                (!qname.is_empty()).then(|| ResourceUri::Symbol {
                    project,
                    qname: decode(qname),
                })
            } else if let Some(route) = tail.strip_prefix("route/") {
                let (method, path) = route.split_once('/')?;
                Some(ResourceUri::Route {
                    project,
                    method: method.to_string(),
                    path: format!("/{}", decode(path)),
                })
            } else {
                None
            }
        }
    }
}

/// A text resource carrying a JSON body.
pub fn json_contents(uri: &str, body: serde_json::Value) -> ResourceContents {
    ResourceContents::text(body.to_string(), uri).with_mime_type("application/json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_architecture_and_health() {
        let a = architecture_uri("demo");
        assert_eq!(
            parse_uri(&a),
            Some(ResourceUri::Architecture {
                project: "demo".into()
            })
        );
        let h = health_uri("demo");
        assert_eq!(
            parse_uri(&h),
            Some(ResourceUri::Health {
                project: "demo".into()
            })
        );
    }

    #[test]
    fn parse_symbol_and_route() {
        let s = symbol_uri("demo", "App\\OrderService::recalculate");
        match parse_uri(&s) {
            Some(ResourceUri::Symbol { project, qname }) => {
                assert_eq!(project, "demo");
                assert_eq!(qname, "App\\OrderService::recalculate");
            }
            other => panic!("expected symbol, got {other:?}"),
        }
        match parse_uri("greda://project/demo/route/POST/api/orders") {
            Some(ResourceUri::Route {
                project,
                method,
                path,
            }) => {
                assert_eq!(project, "demo");
                assert_eq!(method, "POST");
                assert_eq!(path, "/api/orders");
            }
            other => panic!("expected route, got {other:?}"),
        }
    }

    #[test]
    fn uris_are_valid_and_round_trip() {
        let uri = symbol_uri("my app", "App\\Ü::x");
        assert_eq!(uri, "greda://project/my%20app/symbol/App%5C%C3%9C::x");
        assert_eq!(
            parse_uri(&uri),
            Some(ResourceUri::Symbol {
                project: "my app".into(),
                qname: "App\\Ü::x".into()
            })
        );
        assert_eq!(
            parse_uri(&route_uri("p", "GET", "/users/{id}")),
            Some(ResourceUri::Route {
                project: "p".into(),
                method: "GET".into(),
                path: "/users/{id}".into()
            })
        );
        assert_eq!(decode("100%"), "100%");
    }

    #[test]
    fn rejects_foreign_and_malformed_uris() {
        assert!(parse_uri("https://example.com").is_none());
        assert!(parse_uri("greda://project/").is_none());
        assert!(parse_uri("greda://project/demo/bogus").is_none());
    }

    #[test]
    fn lists_two_project_resources() {
        assert_eq!(project_resources("demo").len(), 2);
    }
}
