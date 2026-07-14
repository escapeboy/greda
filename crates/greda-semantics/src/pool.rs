//! A bounded pool of language-server children (ADR-0004: **max 3 concurrent
//! servers, idle-reaped at 90 s**). tsserver on a big monorepo is 1–2 GB, so the
//! cap and the reaper are load-bearing memory controls, not niceties.
//!
//! Checkout removes an idle client from the pool (takes ownership); the returned
//! [`ServerHandle`] returns it on drop. Only *idle* clients live in the pool, so
//! no lock is held across an LSP round-trip.

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::client::{LspClient, SPAWN_TIMEOUT};

/// Hard cap on concurrently-live servers across all roots.
pub const MAX_SERVERS: usize = 3;
/// A client idle longer than this is reaped.
pub const IDLE_REAP: Duration = Duration::from_secs(90);
/// How often the reaper wakes.
const REAP_TICK: Duration = Duration::from_secs(15);

struct Inner {
    idle: Vec<LspClient>,
    /// Count of live servers = idle + checked-out. Enforces [`MAX_SERVERS`].
    live: usize,
    stop: bool,
}

/// A cloneable handle to the shared server pool.
#[derive(Clone)]
pub struct LspPool {
    inner: Arc<(Mutex<Inner>, Condvar)>,
}

impl Default for LspPool {
    fn default() -> Self {
        Self::new()
    }
}

impl LspPool {
    /// Create an empty pool and start its background idle-reaper.
    pub fn new() -> Self {
        let inner = Arc::new((
            Mutex::new(Inner {
                idle: Vec::new(),
                live: 0,
                stop: false,
            }),
            Condvar::new(),
        ));
        let reaper = Arc::clone(&inner);
        std::thread::spawn(move || reaper_loop(reaper));
        LspPool { inner }
    }

    /// Borrow a server initialised against `root`, spawning one if necessary.
    ///
    /// Reuses an idle server for the same root; otherwise spawns a new one if
    /// under [`MAX_SERVERS`]; otherwise waits up to `SPAWN_TIMEOUT` for one to be
    /// returned. Returns `None` if the cap is saturated for the whole wait or the
    /// spawn/handshake fails — the caller then falls back to a heuristic edge
    /// rather than blocking.
    pub fn checkout(&self, root: &Path) -> Option<ServerHandle> {
        let (lock, cvar) = &*self.inner;
        let deadline = Instant::now() + SPAWN_TIMEOUT;
        let mut guard = lock.lock().ok()?;

        loop {
            // Prefer an idle, alive server already bound to this root.
            if let Some(pos) = guard
                .idle
                .iter_mut()
                .position(|c| c.root() == root && c.is_alive())
            {
                let client = guard.idle.swap_remove(pos);
                return Some(ServerHandle {
                    client: Some(client),
                    pool: self.clone(),
                });
            }

            // Room to spawn a new one? Reserve the slot, spawn without the lock.
            if guard.live < MAX_SERVERS {
                guard.live += 1;
                drop(guard);
                let spawned = LspClient::spawn(root, SPAWN_TIMEOUT);
                let mut g = lock.lock().ok()?;
                match spawned {
                    Some(client) => {
                        return Some(ServerHandle {
                            client: Some(client),
                            pool: self.clone(),
                        });
                    }
                    None => {
                        g.live -= 1;
                        cvar.notify_all();
                        return None; // spawn/handshake failed → heuristic fallback
                    }
                }
            }

            // Saturated: wait for a return, bounded by the spawn budget.
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (g, res) = cvar.wait_timeout(guard, deadline - now).ok()?;
            guard = g;
            if res.timed_out() {
                return None;
            }
        }
    }

    fn checkin(&self, mut client: LspClient) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut guard) = lock.lock() {
            if guard.stop || !client.is_alive() {
                guard.live = guard.live.saturating_sub(1);
                // `client` dropped here → child killed.
            } else {
                guard.idle.push(client);
            }
            cvar.notify_all();
        }
    }
}

impl Drop for LspPool {
    fn drop(&mut self) {
        // Only tear down when the last handle goes away (this + reaper + any
        // outstanding ServerHandles hold clones).
        if Arc::strong_count(&self.inner) <= 2 {
            let (lock, cvar) = &*self.inner;
            if let Ok(mut guard) = lock.lock() {
                guard.stop = true;
                guard.idle.clear(); // drop → kill children
                guard.live = 0;
            }
            cvar.notify_all();
        }
    }
}

/// An RAII loan of a pooled server. Deref to drive requests; returns to the pool
/// on drop.
pub struct ServerHandle {
    client: Option<LspClient>,
    pool: LspPool,
}

impl ServerHandle {
    /// The borrowed client.
    pub fn client_mut(&mut self) -> &mut LspClient {
        self.client.as_mut().expect("handle used after drop")
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            self.pool.checkin(client);
        }
    }
}

fn reaper_loop(inner: Arc<(Mutex<Inner>, Condvar)>) {
    let (lock, cvar) = &*inner;
    loop {
        let Ok(guard) = lock.lock() else { return };
        let (guard, _) = match cvar.wait_timeout(guard, REAP_TICK) {
            Ok(g) => g,
            Err(_) => return,
        };
        let mut guard = guard;
        if guard.stop {
            return;
        }
        let now = Instant::now();
        let (keep, reap): (Vec<LspClient>, Vec<LspClient>) = guard
            .idle
            .drain(..)
            .partition(|c| now.duration_since(c.last_used) < IDLE_REAP);
        guard.idle = keep;
        guard.live = guard.live.saturating_sub(reap.len());
        drop(guard);
        drop(reap); // kill idle children *after* releasing the lock

        // Exit once no handles remain (pool + reaper only).
        if Arc::strong_count(&inner) <= 1 {
            return;
        }
    }
}
