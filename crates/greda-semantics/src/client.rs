//! A single `intelephense --stdio` child, spoken to over pipes with `lsp-types`.
//!
//! ADR-0004: Greda **drives** the real server; it does not reimplement it. This
//! type owns one server process, performs the LSP handshake, and exposes the two
//! requests the resolver needs — `textDocument/definition` and `textDocument/hover`
//! (intelephense does **not** advertise `typeDefinition`; the S4 spike verified
//! this, so we never call it).
//!
//! Concurrency: a background reader thread parses framed messages and routes
//! responses to the waiting caller by request id. Requests are time-boxed, so a
//! cold or wedged server yields `None` rather than hanging (ADR-0004 cost #2).

use std::collections::HashMap;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lsp_types::{
    DidOpenTextDocumentParams, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverParams,
    InitializeParams, Position, TextDocumentIdentifier, TextDocumentItem,
    TextDocumentPositionParams, Uri, WorkDoneProgressParams, WorkspaceFolder,
};

use super::jsonrpc;

/// Default budget for the cold-start `initialize` handshake.
pub const SPAWN_TIMEOUT: Duration = Duration::from_secs(15);
/// Default budget for a single `definition`/`hover` request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// One-time, bounded wait for the workspace index (intelephense `indexingEnded`)
/// before the *first* cross-file definition. ADR-0004: time-box cold start; do
/// not block forever. Cross-file facade/container resolution needs the index.
pub const WARM_TIMEOUT: Duration = Duration::from_secs(120);

type Pending = Arc<Mutex<HashMap<i64, Sender<Result<serde_json::Value, String>>>>>;

/// One language-server child process plus its reader thread.
pub struct LspClient {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicI64,
    pending: Pending,
    reader: Option<JoinHandle<()>>,
    /// Project root this server was initialised against (pool reuse key).
    root: PathBuf,
    /// URIs already `didOpen`-ed, so we open each file at most once.
    opened: Mutex<HashMap<String, ()>>,
    /// Set by the reader thread on intelephense's `indexingEnded` notification.
    indexed: Arc<AtomicBool>,
    /// Last time this client served a request — drives idle reaping.
    pub(crate) last_used: Instant,
}

impl LspClient {
    /// The project root this client is bound to.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether the child process is still running.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Spawn `intelephense --stdio`, run the `initialize`/`initialized` handshake,
    /// and return a ready client. Returns `None` if the binary is missing or the
    /// handshake does not complete within `timeout`.
    pub fn spawn(root: &Path, timeout: Duration) -> Option<Self> {
        let mut child = Command::new("intelephense")
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;

        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let stdin = Arc::new(Mutex::new(stdin));
        let indexed = Arc::new(AtomicBool::new(false));

        let reader = {
            let pending = Arc::clone(&pending);
            let stdin = Arc::clone(&stdin);
            let indexed = Arc::clone(&indexed);
            std::thread::spawn(move || reader_loop(BufReader::new(stdout), pending, stdin, indexed))
        };

        let mut client = LspClient {
            child,
            stdin,
            next_id: AtomicI64::new(1),
            pending,
            reader: Some(reader),
            root: root.to_path_buf(),
            opened: Mutex::new(HashMap::new()),
            indexed,
            last_used: Instant::now(),
        };

        if client.initialize(root, timeout).is_none() {
            client.shutdown();
            return None;
        }
        Some(client)
    }

    fn initialize(&mut self, root: &Path, timeout: Duration) -> Option<()> {
        let root_uri = path_to_uri(root)?;
        let params = InitializeParams {
            // `root_uri` is LSP-deprecated in favour of `workspace_folders`, but
            // intelephense still keys its project index on it (verified in the S4
            // spike), so we send both.
            #[allow(deprecated)]
            root_uri: Some(root_uri.clone()),
            workspace_folders: Some(vec![WorkspaceFolder {
                uri: root_uri,
                name: "greda".into(),
            }]),
            initialization_options: Some(serde_json::json!({
                "storagePath": std::env::temp_dir().join("greda-intelephense").to_string_lossy(),
            })),
            ..Default::default()
        };
        self.request("initialize", serde_json::to_value(params).ok()?, timeout)?;
        self.notify("initialized", serde_json::json!({}));
        Some(())
    }

    /// `textDocument/definition` at `position` in `file` (absolute path).
    pub fn definition(
        &mut self,
        file: &Path,
        position: Position,
        timeout: Duration,
    ) -> Option<GotoDefinitionResponse> {
        let uri = self.ensure_open(file)?;
        // Cross-file resolution needs the workspace index. Wait (once, bounded)
        // for `indexingEnded` before the first definition; warm servers no-op.
        self.wait_indexed(WARM_TIMEOUT);
        let params = GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
        };
        let value = self.request(
            "textDocument/definition",
            serde_json::to_value(params).ok()?,
            timeout,
        )?;
        // A null result means "unresolved" — return None, do not fabricate an edge.
        serde_json::from_value::<Option<GotoDefinitionResponse>>(value)
            .ok()
            .flatten()
    }

    /// `textDocument/hover` at `position` in `file`. The hover's leading bold
    /// token carries intelephense's fully-qualified name for the resolved symbol.
    pub fn hover(&mut self, file: &Path, position: Position, timeout: Duration) -> Option<Hover> {
        let uri = self.ensure_open(file)?;
        let params = HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        };
        let value = self.request(
            "textDocument/hover",
            serde_json::to_value(params).ok()?,
            timeout,
        )?;
        serde_json::from_value::<Option<Hover>>(value)
            .ok()
            .flatten()
    }

    /// Block until the workspace index is ready or `timeout` elapses. Returns
    /// immediately once indexed (or once already-timed-out on a prior call).
    pub(crate) fn wait_indexed(&self, timeout: Duration) {
        if self.indexed.load(Ordering::Relaxed) {
            return;
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.indexed.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn ensure_open(&mut self, file: &Path) -> Option<Uri> {
        let uri = path_to_uri(file)?;
        let key = uri.as_str().to_string();
        {
            let opened = self.opened.lock().ok()?;
            if opened.contains_key(&key) {
                return Some(uri);
            }
        }
        let text = std::fs::read_to_string(file).ok()?;
        let params = DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri: uri.clone(),
                language_id: "php".into(),
                version: 1,
                text,
            },
        };
        self.notify("textDocument/didOpen", serde_json::to_value(params).ok()?);
        self.opened.lock().ok()?.insert(key, ());
        Some(uri)
    }

    /// Send a request and block for its response up to `timeout`. `None` on
    /// timeout, transport error, or a server-side error result.
    fn request(
        &mut self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
    ) -> Option<serde_json::Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx): (_, Receiver<Result<serde_json::Value, String>>) = channel();
        self.pending.lock().ok()?.insert(id, tx);

        let envelope = serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if self.send(&envelope).is_none() {
            self.pending.lock().ok()?.remove(&id);
            return None;
        }

        let result = rx.recv_timeout(timeout);
        self.pending.lock().ok()?.remove(&id);
        self.last_used = Instant::now();
        match result {
            Ok(Ok(v)) => Some(v),
            _ => None,
        }
    }

    fn notify(&self, method: &str, params: serde_json::Value) {
        let envelope = serde_json::json!({"jsonrpc":"2.0","method":method,"params":params});
        let _ = self.send(&envelope);
    }

    fn send(&self, envelope: &serde_json::Value) -> Option<()> {
        let mut stdin = self.stdin.lock().ok()?;
        jsonrpc::write_value(&mut *stdin, envelope).ok()
    }

    /// Best-effort graceful shutdown, then kill the child. Idempotent.
    pub fn shutdown(&mut self) {
        let _ = self.request("shutdown", serde_json::Value::Null, Duration::from_secs(2));
        self.notify("exit", serde_json::Value::Null);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        // Kill the child so the reader thread hits EOF and joins.
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

/// Reader thread: parse framed messages, route responses to waiting callers, and
/// answer server→client requests with a null result so the server never stalls.
fn reader_loop(
    mut reader: BufReader<std::process::ChildStdout>,
    pending: Pending,
    stdin: Arc<Mutex<ChildStdin>>,
    indexed: Arc<AtomicBool>,
) {
    // Loop ends on EOF or a framing error — the server is gone either way.
    while let Ok(Some(body)) = jsonrpc::read_message(&mut reader) {
        let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&body) else {
            continue;
        };

        let has_id = msg.get("id").map(|v| !v.is_null()).unwrap_or(false);
        let is_response = has_id && (msg.get("result").is_some() || msg.get("error").is_some());
        let method = msg.get("method").and_then(|m| m.as_str());

        if method == Some("indexingEnded") {
            indexed.store(true, Ordering::Relaxed);
        }

        if is_response {
            let Some(id) = msg.get("id").and_then(|v| v.as_i64()) else {
                continue;
            };
            let sender = pending.lock().ok().and_then(|mut p| p.remove(&id));
            if let Some(tx) = sender {
                let payload = if let Some(err) = msg.get("error") {
                    Err(err.to_string())
                } else {
                    Ok(msg
                        .get("result")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null))
                };
                let _ = tx.send(payload);
            }
        } else if method.is_some() && has_id {
            // Server→client request (e.g. workspace/configuration,
            // window/workDoneProgress/create). intelephense tolerates a null
            // result (verified in the S4 spike); reply so it does not block.
            if let (Some(id), Ok(mut w)) = (msg.get("id").cloned(), stdin.lock()) {
                let reply =
                    serde_json::json!({"jsonrpc":"2.0","id":id,"result":serde_json::Value::Null});
                let _ = jsonrpc::write_value(&mut *w, &reply);
            }
        }
        // Notifications (method, no id) are ignored — the resolver is pull-based.
    }
}

/// Build a `file://` URI for an absolute path, percent-encoding spaces.
pub(crate) fn path_to_uri(path: &Path) -> Option<Uri> {
    let s = path.to_str()?.replace(' ', "%20");
    Uri::from_str(&format!("file://{s}")).ok()
}
