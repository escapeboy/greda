//! MCP **2026-07-28** protocol support, alongside the legacy handshake format.
//!
//! The 2026-07-28 revision reshapes the message layer in four ways this module
//! implements:
//!
//! * **SEP-2575** — `initialize`/`initialized` are gone. `protocolVersion`,
//!   `clientInfo` and `clientCapabilities` ride in `params._meta` on *every*
//!   request, and a server **MUST** answer `server/discover`.
//! * **SEP-2567** — no `Mcp-Session-Id`, no protocol-level session. Every
//!   request is self-contained, so this dispatcher keeps no cross-request state.
//! * **SEP-2243** — Streamable HTTP mirrors body fields into `MCP-Protocol-Version`,
//!   `Mcp-Method` and `Mcp-Name` headers; a header/body mismatch is rejected.
//! * **SEP-2549** — cacheable results carry `ttlMs` + `cacheScope`, and *every*
//!   result carries `resultType`.
//!
//! `rmcp` 2.2 knows the version string but still models the 2025 result shapes
//! (its `ListToolsResult` cannot express the now-required `ttlMs`/`cacheScope`/
//! `resultType`), so the stateless path is dispatched here over `serde_json`
//! values and rendered to the 2026 shapes directly. Legacy clients keep going
//! through `rmcp`'s handler untouched — see [`crate::transport`] for the routing.

use axum::http::HeaderMap;
use serde_json::{Map, Value, json};

use crate::server::GredaServer;

/// `_meta` key carrying the protocol version of a request (SEP-2575). Required.
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// `_meta` key carrying the client's self-reported identity (SEP-2575).
pub const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
/// `_meta` key carrying the client's per-request capabilities (SEP-2575).
pub const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
/// `_meta` key under which a result reports the server identity (SEP-2575).
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// The stateless revision this server implements.
pub const V_2026_07_28: &str = "2026-07-28";
/// The legacy handshake revision still served for backward compatibility.
pub const V_2025_11_25: &str = "2025-11-25";

/// Versions advertised by `server/discover`, newest first.
pub const SUPPORTED_VERSIONS: [&str; 2] = [V_2026_07_28, V_2025_11_25];

/// The `server/discover` method name (SEP-2575).
pub const METHOD_DISCOVER: &str = "server/discover";

/// JSON-RPC error: HTTP headers disagree with the body, or a required standard
/// header is missing/malformed (SEP-2243).
pub const HEADER_MISMATCH: i32 = -32020;
/// JSON-RPC error: the requested protocol version is unknown or unsupported.
pub const UNSUPPORTED_PROTOCOL_VERSION: i32 = -32022;
/// JSON-RPC error: unknown method.
pub const METHOD_NOT_FOUND: i32 = -32601;
/// JSON-RPC error: malformed request.
pub const INVALID_REQUEST: i32 = -32600;
/// JSON-RPC error: bad params.
pub const INVALID_PARAMS: i32 = -32602;

/// `ttlMs` for the tool/prompt/resource catalogues (SEP-2549). Greda's surface
/// is a compile-time constant — six tools, four prompts, two templates, fixed by
/// `mcp-surface.md` — so a day is generous and still bounded.
pub const CATALOGUE_TTL_MS: u64 = 86_400_000;

/// `cacheScope` for the catalogues: no user-specific data, so a shared cache may
/// serve them across authorization contexts.
pub const CACHE_SCOPE_PUBLIC: &str = "public";

/// `cacheScope` for per-project reads, which are scoped to the caller's own
/// indexed data and must not be shared across authorization contexts.
pub const CACHE_SCOPE_PRIVATE: &str = "private";

/// `ttlMs` for resource reads: the graph changes as the repo is re-indexed, so
/// this is short enough that a client re-fetches within a working session.
pub const RESOURCE_TTL_MS: u64 = 5_000;

/// The `_meta` fields SEP-2575 moves out of the removed handshake.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestMeta {
    /// `io.modelcontextprotocol/protocolVersion` — required on 2026 requests.
    pub protocol_version: Option<String>,
    /// `io.modelcontextprotocol/clientInfo` — the client's self-reported identity.
    pub client_info: Option<Value>,
    /// `io.modelcontextprotocol/clientCapabilities` — declared per request.
    pub client_capabilities: Option<Value>,
}

impl RequestMeta {
    /// Read the SEP-2575 `_meta` block out of a request's `params`.
    pub fn from_params(params: Option<&Value>) -> Self {
        let meta = params.and_then(|p| p.get("_meta"));
        Self {
            protocol_version: meta
                .and_then(|m| m.get(META_PROTOCOL_VERSION))
                .and_then(Value::as_str)
                .map(str::to_owned),
            client_info: meta.and_then(|m| m.get(META_CLIENT_INFO)).cloned(),
            client_capabilities: meta.and_then(|m| m.get(META_CLIENT_CAPABILITIES)).cloned(),
        }
    }
}

/// Is this message in the 2026-07-28 stateless format?
///
/// Two independent signals, either of which is decisive: `server/discover` only
/// exists in 2026, and `_meta.io.modelcontextprotocol/protocolVersion` is the
/// per-request version carrier that replaced the handshake. A legacy client
/// opens with `initialize` and never sets that key, so the two formats are
/// distinguishable per message without any negotiated state.
pub fn is_stateless_request(msg: &Value) -> bool {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    if method == "initialize" || method.starts_with("notifications/") {
        return false;
    }
    if method == METHOD_DISCOVER {
        return true;
    }
    RequestMeta::from_params(msg.get("params"))
        .protocol_version
        .is_some()
}

/// Do we serve this protocol version? Unknown versions get an
/// `UnsupportedProtocolVersionError` rather than a best-effort answer.
pub fn is_supported_version(version: &str) -> bool {
    SUPPORTED_VERSIONS.contains(&version)
}

/// Build a JSON-RPC error response.
pub fn error_response(
    id: Value,
    code: i32,
    message: impl Into<String>,
    data: Option<Value>,
) -> Value {
    let mut err = json!({ "code": code, "message": message.into() });
    if let Some(data) = data
        && let Value::Object(ref mut m) = err
    {
        m.insert("data".into(), data);
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": err })
}

/// The `UnsupportedProtocolVersionError` body (code `-32022`), which lists what
/// the client should retry with.
pub fn unsupported_version_response(id: Value, requested: &str) -> Value {
    error_response(
        id,
        UNSUPPORTED_PROTOCOL_VERSION,
        format!("Unsupported protocol version: {requested}"),
        Some(json!({ "requested": requested, "supported": SUPPORTED_VERSIONS })),
    )
}

/// Wrap a result payload in a JSON-RPC response.
fn result_response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Stamp the fields every 2026 result carries: `resultType` (always, per the
/// schema's `Result`) and the server identity in `_meta`.
fn finish_result(server: &GredaServer, mut obj: Map<String, Value>) -> Value {
    obj.insert("resultType".into(), json!("complete"));
    let info = server.implementation_json();
    obj.entry("_meta".to_string())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .expect("_meta is an object")
        .insert(META_SERVER_INFO.into(), info);
    Value::Object(obj)
}

/// Additionally stamp the SEP-2549 cache hints, required on every list/read result.
fn finish_cacheable(
    server: &GredaServer,
    mut obj: Map<String, Value>,
    ttl_ms: u64,
    scope: &str,
) -> Value {
    obj.insert("ttlMs".into(), json!(ttl_ms));
    obj.insert("cacheScope".into(), json!(scope));
    finish_result(server, obj)
}

/// Serialise a value into a JSON object map, or an empty map if it is not one.
fn as_object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// The `server/discover` payload (SEP-2575): what `initialize` used to return,
/// minus any per-session state, plus the list of versions we can speak.
pub fn discover_result(server: &GredaServer) -> Value {
    let info = server.get_info_public();
    let mut obj = Map::new();
    obj.insert(
        "capabilities".into(),
        serde_json::to_value(&info.capabilities).unwrap_or_else(|_| json!({})),
    );
    obj.insert("supportedVersions".into(), json!(SUPPORTED_VERSIONS));
    if let Some(instructions) = info.instructions.as_ref() {
        obj.insert("instructions".into(), json!(instructions));
    }
    finish_cacheable(server, obj, CATALOGUE_TTL_MS, CACHE_SCOPE_PUBLIC)
}

/// Dispatch one stateless (2026-07-28) JSON-RPC message.
///
/// Returns `None` for notifications, which take no response. Every request is
/// self-contained (SEP-2567): nothing here reads or writes cross-request state.
pub fn dispatch(server: &GredaServer, msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    // A message without an `id` is a notification: handle-and-stay-silent.
    let id = msg.get("id")?.clone();
    let params = msg.get("params");

    let meta = RequestMeta::from_params(params);
    // `server/discover` is how a client finds out which versions we speak, so it
    // is the one method that must answer even when the version is unknown.
    if let Some(version) = meta.protocol_version.as_deref()
        && !is_supported_version(version)
        && method != METHOD_DISCOVER
    {
        return Some(unsupported_version_response(id, version));
    }

    let result = match method {
        METHOD_DISCOVER => discover_result(server),
        "ping" => finish_result(server, Map::new()),
        "tools/list" => {
            let tools = serde_json::to_value(crate::tooldefs::all_tools()).unwrap_or(json!([]));
            let mut obj = Map::new();
            obj.insert("tools".into(), tools);
            finish_cacheable(server, obj, CATALOGUE_TTL_MS, CACHE_SCOPE_PUBLIC)
        }
        "prompts/list" => {
            let prompts = serde_json::to_value(crate::prompts::all_prompts()).unwrap_or(json!([]));
            let mut obj = Map::new();
            obj.insert("prompts".into(), prompts);
            finish_cacheable(server, obj, CATALOGUE_TTL_MS, CACHE_SCOPE_PUBLIC)
        }
        "resources/list" => {
            let resources = serde_json::to_value(server.all_resources()).unwrap_or(json!([]));
            let mut obj = Map::new();
            obj.insert("resources".into(), resources);
            finish_cacheable(server, obj, CATALOGUE_TTL_MS, CACHE_SCOPE_PRIVATE)
        }
        "resources/templates/list" => {
            let templates =
                serde_json::to_value(crate::resources::all_templates()).unwrap_or(json!([]));
            let mut obj = Map::new();
            obj.insert("resourceTemplates".into(), templates);
            finish_cacheable(server, obj, CATALOGUE_TTL_MS, CACHE_SCOPE_PUBLIC)
        }
        "tools/call" => {
            let name = params.and_then(|p| p.get("name")).and_then(Value::as_str);
            let Some(name) = name else {
                return Some(error_response(
                    id,
                    INVALID_PARAMS,
                    "`name` is required for tools/call",
                    None,
                ));
            };
            let args = params
                .and_then(|p| p.get("arguments"))
                .and_then(|a| a.as_object().cloned());
            match server.call_tool_stateless(name, args) {
                Ok(result) => {
                    let obj = as_object(serde_json::to_value(result).unwrap_or(json!({})));
                    finish_result(server, obj)
                }
                Err(e) => {
                    return Some(error_response(id, e.code.0, e.message.to_string(), e.data));
                }
            }
        }
        "prompts/get" => {
            let name = params.and_then(|p| p.get("name")).and_then(Value::as_str);
            let Some(name) = name else {
                return Some(error_response(
                    id,
                    INVALID_PARAMS,
                    "`name` is required for prompts/get",
                    None,
                ));
            };
            let arg = |k: &str| {
                params
                    .and_then(|p| p.get("arguments"))
                    .and_then(|m| m.get(k))
                    .and_then(Value::as_str)
            };
            let project = arg("project");
            let extra = arg("since").or_else(|| arg("route"));
            match crate::prompts::render(name, project, extra) {
                Some(result) => {
                    let obj = as_object(serde_json::to_value(result).unwrap_or(json!({})));
                    finish_result(server, obj)
                }
                None => {
                    return Some(error_response(
                        id,
                        INVALID_PARAMS,
                        format!("unknown prompt `{name}`"),
                        None,
                    ));
                }
            }
        }
        "resources/read" => {
            let uri = params.and_then(|p| p.get("uri")).and_then(Value::as_str);
            let Some(uri) = uri else {
                return Some(error_response(
                    id,
                    INVALID_PARAMS,
                    "`uri` is required for resources/read",
                    None,
                ));
            };
            match server.read_resource_stateless(uri) {
                Ok(result) => {
                    let obj = as_object(serde_json::to_value(result).unwrap_or(json!({})));
                    finish_cacheable(server, obj, RESOURCE_TTL_MS, CACHE_SCOPE_PRIVATE)
                }
                Err(e) => {
                    return Some(error_response(id, e.code.0, e.message.to_string(), e.data));
                }
            }
        }
        other => {
            return Some(error_response(
                id,
                METHOD_NOT_FOUND,
                format!("unknown method `{other}`"),
                None,
            ));
        }
    };
    Some(result_response(id, result))
}

/// Decode the SEP-2243 Base64 sentinel form `=?base64?<b64>?=`, used when a
/// header value cannot be carried as plain ASCII. Plain values pass through.
pub fn decode_header_value(raw: &str) -> Option<String> {
    let Some(inner) = raw
        .strip_prefix("=?base64?")
        .and_then(|s| s.strip_suffix("?="))
    else {
        return Some(raw.to_owned());
    };
    let bytes = base64_decode(inner)?;
    String::from_utf8(bytes).ok()
}

/// Minimal standard-alphabet Base64 decoder (with optional `=` padding).
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    const fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let cleaned: Vec<u8> = input.bytes().filter(|b| *b != b'=').collect();
    let mut out = Vec::with_capacity(cleaned.len() * 3 / 4);
    for chunk in cleaned.chunks(4) {
        let mut buf = 0u32;
        for (i, byte) in chunk.iter().enumerate() {
            buf |= u32::from(val(*byte)?) << (18 - 6 * i);
        }
        let bytes = [(buf >> 16) as u8, (buf >> 8) as u8, buf as u8];
        out.extend_from_slice(&bytes[..chunk.len() - 1]);
    }
    Some(out)
}

/// Which body field, if any, `Mcp-Name` mirrors for this method (SEP-2243).
fn mcp_name_source(method: &str, params: Option<&Value>) -> Option<String> {
    let field = match method {
        "tools/call" | "prompts/get" => "name",
        "resources/read" => "uri",
        _ => return None,
    };
    params
        .and_then(|p| p.get(field))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The outcome of SEP-2243 header validation: an HTTP status and a JSON-RPC
/// error body to return verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct HeaderRejection {
    /// The JSON-RPC error code (`-32020` or `-32022`).
    pub code: i32,
    /// A human-readable explanation naming the offending header.
    pub message: String,
    /// Structured detail, present for the unsupported-version case.
    pub data: Option<Value>,
}

impl HeaderRejection {
    fn mismatch(message: impl Into<String>) -> Self {
        Self {
            code: HEADER_MISMATCH,
            message: message.into(),
            data: None,
        }
    }

    /// Render as a JSON-RPC error response for the given request id.
    pub fn into_response(self, id: Value) -> Value {
        error_response(id, self.code, self.message, self.data)
    }
}

/// Validate the SEP-2243 standard request headers against the JSON-RPC body.
///
/// A load balancer may route on the header while the server executes on the
/// body; letting the two disagree is the vulnerability this closes. Header
/// *names* compare case-insensitively (`HeaderMap` already does), header
/// *values* case-sensitively, after Base64-sentinel decoding.
pub fn validate_headers(headers: &HeaderMap, msg: &Value) -> Result<(), HeaderRejection> {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params");
    let get = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };

    // MCP-Protocol-Version: must be present and equal the body's `_meta` value.
    let body_version = RequestMeta::from_params(params).protocol_version;
    let Some(header_version) = get("mcp-protocol-version") else {
        return Err(HeaderRejection::mismatch(
            "Header mismatch: required header MCP-Protocol-Version is missing",
        ));
    };
    if let Some(body_version) = body_version.as_deref()
        && body_version != header_version
    {
        return Err(HeaderRejection::mismatch(format!(
            "Header mismatch: MCP-Protocol-Version header value '{header_version}' \
             does not match body value '{body_version}'"
        )));
    }
    if !is_supported_version(&header_version) {
        return Err(HeaderRejection {
            code: UNSUPPORTED_PROTOCOL_VERSION,
            message: format!("Unsupported protocol version: {header_version}"),
            data: Some(json!({
                "requested": header_version,
                "supported": SUPPORTED_VERSIONS,
            })),
        });
    }

    // Mcp-Method: required on all requests, mirrors `method`.
    let Some(header_method) = get("mcp-method") else {
        return Err(HeaderRejection::mismatch(
            "Header mismatch: required header Mcp-Method is missing",
        ));
    };
    if header_method != method {
        return Err(HeaderRejection::mismatch(format!(
            "Header mismatch: Mcp-Method header value '{header_method}' \
             does not match body value '{method}'"
        )));
    }

    // Mcp-Name: required only where the body carries a name/uri to mirror.
    if let Some(body_name) = mcp_name_source(method, params) {
        let Some(raw) = get("mcp-name") else {
            return Err(HeaderRejection::mismatch(
                "Header mismatch: required header Mcp-Name is missing",
            ));
        };
        let Some(decoded) = decode_header_value(&raw) else {
            return Err(HeaderRejection::mismatch(
                "Header mismatch: Mcp-Name header value is not valid Base64",
            ));
        };
        if decoded != body_name {
            return Err(HeaderRejection::mismatch(format!(
                "Header mismatch: Mcp-Name header value '{decoded}' \
                 does not match body value '{body_name}'"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
    }

    fn meta_params(extra: Value) -> Value {
        let mut m = as_object(extra);
        m.insert(
            "_meta".into(),
            json!({
                META_PROTOCOL_VERSION: V_2026_07_28,
                META_CLIENT_INFO: { "name": "probe", "version": "1" },
                META_CLIENT_CAPABILITIES: {},
            }),
        );
        Value::Object(m)
    }

    #[test]
    fn legacy_initialize_is_not_stateless() {
        let init = req(
            "initialize",
            json!({ "protocolVersion": "2025-11-25", "capabilities": {} }),
        );
        assert!(!is_stateless_request(&init));
    }

    #[test]
    fn meta_protocol_version_marks_a_request_stateless() {
        assert!(is_stateless_request(&req(
            "tools/list",
            meta_params(json!({}))
        )));
        // The same method without the `_meta` carrier is the legacy format.
        assert!(!is_stateless_request(&req("tools/list", json!({}))));
    }

    #[test]
    fn discover_is_stateless_even_without_meta() {
        assert!(is_stateless_request(&req(METHOD_DISCOVER, json!({}))));
    }

    #[test]
    fn request_meta_reads_all_three_sep_2575_keys() {
        let params = meta_params(json!({}));
        let meta = RequestMeta::from_params(Some(&params));
        assert_eq!(meta.protocol_version.as_deref(), Some(V_2026_07_28));
        assert_eq!(meta.client_info.unwrap()["name"], json!("probe"));
        assert_eq!(meta.client_capabilities, Some(json!({})));
    }

    #[test]
    fn base64_sentinel_round_trips() {
        // "Hello, 世界" from the spec's encoding examples.
        assert_eq!(
            decode_header_value("=?base64?SGVsbG8sIOS4lueVjA==?=").as_deref(),
            Some("Hello, 世界")
        );
        // A plain ASCII value passes through untouched.
        assert_eq!(
            decode_header_value("greda_search").as_deref(),
            Some("greda_search")
        );
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        h
    }

    #[test]
    fn matching_headers_pass() {
        let msg = req("tools/call", meta_params(json!({ "name": "greda_search" })));
        let h = headers(&[
            ("mcp-protocol-version", V_2026_07_28),
            ("mcp-method", "tools/call"),
            ("mcp-name", "greda_search"),
        ]);
        assert_eq!(validate_headers(&h, &msg), Ok(()));
    }

    #[test]
    fn mismatched_mcp_name_is_rejected() {
        let msg = req("tools/call", meta_params(json!({ "name": "greda_search" })));
        let h = headers(&[
            ("mcp-protocol-version", V_2026_07_28),
            ("mcp-method", "tools/call"),
            ("mcp-name", "greda_trace"),
        ]);
        let err = validate_headers(&h, &msg).unwrap_err();
        assert_eq!(err.code, HEADER_MISMATCH);
        assert!(err.message.contains("Mcp-Name"), "{}", err.message);
    }

    #[test]
    fn missing_mcp_method_is_rejected() {
        let msg = req("tools/list", meta_params(json!({})));
        let h = headers(&[("mcp-protocol-version", V_2026_07_28)]);
        let err = validate_headers(&h, &msg).unwrap_err();
        assert_eq!(err.code, HEADER_MISMATCH);
        assert!(err.message.contains("Mcp-Method"), "{}", err.message);
    }

    #[test]
    fn header_body_version_disagreement_is_rejected() {
        let msg = req("tools/list", meta_params(json!({})));
        let h = headers(&[
            ("mcp-protocol-version", V_2025_11_25),
            ("mcp-method", "tools/list"),
        ]);
        let err = validate_headers(&h, &msg).unwrap_err();
        assert_eq!(err.code, HEADER_MISMATCH);
        assert!(
            err.message.contains("MCP-Protocol-Version"),
            "{}",
            err.message
        );
    }

    #[test]
    fn unknown_version_gets_the_unsupported_error_with_supported_list() {
        let msg = req(
            "tools/list",
            json!({ "_meta": { META_PROTOCOL_VERSION: "1999-01-01" } }),
        );
        let h = headers(&[
            ("mcp-protocol-version", "1999-01-01"),
            ("mcp-method", "tools/list"),
        ]);
        let err = validate_headers(&h, &msg).unwrap_err();
        assert_eq!(err.code, UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(err.data.unwrap()["supported"], json!(SUPPORTED_VERSIONS));
    }

    #[test]
    fn mcp_name_is_not_required_for_methods_without_a_name() {
        // `Mcp-Name` mirrors params.name/params.uri; tools/list has neither.
        let msg = req("tools/list", meta_params(json!({})));
        let h = headers(&[
            ("mcp-protocol-version", V_2026_07_28),
            ("mcp-method", "tools/list"),
        ]);
        assert_eq!(validate_headers(&h, &msg), Ok(()));
    }
}
