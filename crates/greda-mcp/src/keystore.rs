//! Bearer-token storage in the OS keystore (ADR-0006).
//!
//! The MCP bearer token for the Streamable HTTP transport lives in the OS
//! credential store — Keychain (macOS), Credential Manager (Windows), Secret
//! Service (Linux) — via the `keyring` crate. **Never a dotfile.** This is the
//! explicit fix for the plaintext-PAT class of finding called out in ADR-0006.

use keyring::Entry;

/// Keychain service name under which the daemon token is stored.
pub const KEYRING_SERVICE: &str = "greda-mcp";
/// Keychain account/username for the loopback HTTP bearer token.
pub const KEYRING_ACCOUNT: &str = "http-bearer-token";

/// Errors from keystore access.
#[derive(Debug, thiserror::Error)]
pub enum KeystoreError {
    /// The underlying OS credential store failed.
    #[error("keystore: {0}")]
    Keyring(#[from] keyring::Error),
}

/// Handle to the daemon's bearer-token entry in the OS keystore.
pub struct TokenStore {
    entry: Entry,
}

impl TokenStore {
    /// Open the keystore entry for the daemon token. Does not touch the store
    /// until a get/set call is made.
    pub fn open() -> Result<Self, KeystoreError> {
        Ok(Self {
            entry: Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)?,
        })
    }

    /// Read the current token, or `None` if none has been provisioned yet.
    pub fn get(&self) -> Result<Option<String>, KeystoreError> {
        match self.entry.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Persist a token into the OS keystore.
    pub fn set(&self, token: &str) -> Result<(), KeystoreError> {
        self.entry.set_password(token)?;
        Ok(())
    }

    /// Return the existing token, or generate + persist a fresh one and return
    /// it. Used by `greda serve --http` on first run so the operator never has
    /// to hand-write a secret into a config file.
    pub fn get_or_create(&self) -> Result<String, KeystoreError> {
        if let Some(token) = self.get()? {
            return Ok(token);
        }
        let token = generate_token();
        self.set(&token)?;
        Ok(token)
    }
}

/// Generate a 256-bit random bearer token, hex-encoded.
///
/// Each `RandomState` is seeded from the OS RNG at construction (std seeds it
/// via `getrandom`), so hashing a fixed value yields 64 random bits per round.
/// Four rounds → 256 bits. Good enough for a loopback-only bearer secret that
/// never leaves the machine (ADR-0006).
fn generate_token() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let mut out = String::with_capacity(64);
    for round in 0..4u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(round);
        write_hex_u64(&mut out, h.finish());
    }
    out
}

fn write_hex_u64(out: &mut String, mut v: u64) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buf = [0u8; 16];
    for slot in buf.iter_mut() {
        *slot = HEX[(v & 0xf) as usize];
        v >>= 4;
    }
    for &b in buf.iter().rev() {
        out.push(b as char);
    }
}
