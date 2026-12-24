//! FTS5 `greda_split` custom tokenizer (lane B).
//!
//! Splits identifiers on camelCase / snake_case / PascalCase boundaries so that
//! `getUserName` is indexed as `get` · `user` · `name` and is therefore found by
//! a query for `user`. Registration uses the FTS5 extension C API
//! (`fts5_api::xCreateTokenizer`), reached through the documented
//! `SELECT fts5(?1)` + `sqlite3_bind_pointer("fts5_api_ptr")` handshake.
//!
//! ## Coordinator wiring note
//!
//! The v1→v2 migration in `schema.rs` recreates `symbols_fts` with
//! `tokenize = 'greda_split'`. FTS5 validates the tokenizer name at
//! `CREATE VIRTUAL TABLE` time, so the tokenizer **must be registered on a
//! connection before that migration runs**. This module registers it
//! **process-globally** via `sqlite3_auto_extension` (installed by a load-time
//! constructor), so *every* SQLite connection opened in the process — including
//! the one `schema::open` migrates — has `greda_split` available with no change
//! to `graph.rs` / `schema.rs`. [`register_tokenizer`] is additionally exposed
//! so a coordinator may wire explicit per-connection registration into
//! `Store::open` if the global auto-extension is ever disabled.
#![allow(unsafe_code)]

use std::ffi::{c_char, c_int, c_void};

use rusqlite::Connection;
use rusqlite::ffi;

use crate::error::{Error, Result};

/// Opaque tokenizer instance handle (we are stateless; a 1-byte box stands in).
type Fts5Tokenizer = c_void;

/// The `xToken` callback FTS5 hands us; we call it once per emitted sub-token.
type XTokenFn = unsafe extern "C" fn(
    *mut c_void,   // pCtx
    c_int,         // tflags
    *const c_char, // pToken
    c_int,         // nToken
    c_int,         // iStart
    c_int,         // iEnd
) -> c_int;

#[repr(C)]
struct Fts5TokenizerV1 {
    x_create: unsafe extern "C" fn(
        *mut c_void,
        *const *const c_char,
        c_int,
        *mut *mut Fts5Tokenizer,
    ) -> c_int,
    x_delete: unsafe extern "C" fn(*mut Fts5Tokenizer),
    x_tokenize: unsafe extern "C" fn(
        *mut Fts5Tokenizer,
        *mut c_void,
        c_int,
        *const c_char,
        c_int,
        XTokenFn,
    ) -> c_int,
}

// Only `i_version` and `x_create_tokenizer` are read; the remaining members are
// kept as opaque pointers purely so the struct layout matches `fts5_api`.
#[repr(C)]
struct Fts5Api {
    i_version: c_int,
    x_create_tokenizer: unsafe extern "C" fn(
        *mut Fts5Api,
        *const c_char,
        *mut c_void,
        *mut Fts5TokenizerV1,
        Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_int,
    x_find_tokenizer: *mut c_void,
    x_create_function: *mut c_void,
}

unsafe extern "C" fn x_create(
    _ctx: *mut c_void,
    _argv: *const *const c_char,
    _argc: c_int,
    pp_out: *mut *mut Fts5Tokenizer,
) -> c_int {
    let handle = Box::into_raw(Box::new(0u8));
    unsafe { *pp_out = handle.cast::<Fts5Tokenizer>() };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_delete(p: *mut Fts5Tokenizer) {
    if !p.is_null() {
        unsafe { drop(Box::from_raw(p.cast::<u8>())) };
    }
}

unsafe extern "C" fn x_tokenize(
    _tok: *mut Fts5Tokenizer,
    p_ctx: *mut c_void,
    _flags: c_int,
    p_text: *const c_char,
    n_text: c_int,
    x_token: XTokenFn,
) -> c_int {
    if p_text.is_null() || n_text <= 0 {
        return ffi::SQLITE_OK;
    }
    let text = unsafe { std::slice::from_raw_parts(p_text.cast::<u8>(), n_text as usize) };
    let n = text.len();
    let mut buf: Vec<u8> = Vec::new();
    let mut i = 0usize;
    while i < n {
        while i < n && !text[i].is_ascii_alphanumeric() {
            i += 1;
        }
        if i >= n {
            break;
        }
        let word_start = i;
        while i < n && text[i].is_ascii_alphanumeric() {
            i += 1;
        }
        let word_end = i;
        // Split the word run at camelCase / acronym / digit boundaries.
        let mut s = word_start;
        let mut k = word_start + 1;
        while k < word_end {
            if is_boundary(text, k, word_end) {
                let rc = emit(&mut buf, text, s, k, p_ctx, x_token);
                if rc != ffi::SQLITE_OK {
                    return rc;
                }
                s = k;
            }
            k += 1;
        }
        let rc = emit(&mut buf, text, s, word_end, p_ctx, x_token);
        if rc != ffi::SQLITE_OK {
            return rc;
        }
    }
    ffi::SQLITE_OK
}

/// Is there a token boundary immediately *before* byte `k` within `[.., end)`?
fn is_boundary(b: &[u8], k: usize, end: usize) -> bool {
    let prev = b[k - 1];
    let cur = b[k];
    // lower/digit → upper : `getUser` -> get | User
    if (prev.is_ascii_lowercase() || prev.is_ascii_digit()) && cur.is_ascii_uppercase() {
        return true;
    }
    // UPPER, UPPER, lower : acronym end `HTTPServer` -> HTTP | Server
    if prev.is_ascii_uppercase()
        && cur.is_ascii_uppercase()
        && k + 1 < end
        && b[k + 1].is_ascii_lowercase()
    {
        return true;
    }
    // letter ↔ digit transitions
    if prev.is_ascii_alphabetic() && cur.is_ascii_digit() {
        return true;
    }
    if prev.is_ascii_digit() && cur.is_ascii_alphabetic() {
        return true;
    }
    false
}

/// Lower-case `text[start..end]` and hand it to FTS5 with real byte offsets.
fn emit(
    buf: &mut Vec<u8>,
    text: &[u8],
    start: usize,
    end: usize,
    p_ctx: *mut c_void,
    x_token: XTokenFn,
) -> c_int {
    if end <= start {
        return ffi::SQLITE_OK;
    }
    buf.clear();
    buf.extend(text[start..end].iter().map(u8::to_ascii_lowercase));
    unsafe {
        x_token(
            p_ctx,
            0,
            buf.as_ptr().cast::<c_char>(),
            buf.len() as c_int,
            start as c_int,
            end as c_int,
        )
    }
}

/// Register `greda_split` on a single open connection. Idempotent (re-registration
/// overwrites). Normally unnecessary because the load-time auto-extension already
/// installs it on every connection; provided for explicit coordinator wiring.
pub fn register_tokenizer(conn: &Connection) -> Result<()> {
    let rc = unsafe { register_on_db(conn.handle()) };
    if rc != ffi::SQLITE_OK {
        return Err(Error::Storage(rusqlite::Error::SqliteFailure(
            ffi::Error::new(rc),
            Some("failed to register greda_split FTS5 tokenizer".to_string()),
        )));
    }
    Ok(())
}

unsafe fn register_on_db(db: *mut ffi::sqlite3) -> c_int {
    // Preparing the statement reads the schema, which another connection may have
    // locked. This runs inside `sqlite3_open`, before the caller can set a timeout.
    unsafe { ffi::sqlite3_busy_timeout(db, 5000) };
    let sql = c"SELECT fts5(?1)";
    let mut stmt: *mut ffi::sqlite3_stmt = std::ptr::null_mut();
    let rc =
        unsafe { ffi::sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) };
    if rc != ffi::SQLITE_OK {
        return rc;
    }
    let mut p_api: *mut Fts5Api = std::ptr::null_mut();
    let ptr_type = c"fts5_api_ptr";
    unsafe {
        ffi::sqlite3_bind_pointer(
            stmt,
            1,
            (&mut p_api as *mut *mut Fts5Api).cast::<c_void>(),
            ptr_type.as_ptr(),
            None,
        );
        ffi::sqlite3_step(stmt);
        ffi::sqlite3_finalize(stmt);
    }
    if p_api.is_null() {
        return ffi::SQLITE_ERROR;
    }
    static TOKENIZER: Fts5TokenizerV1 = Fts5TokenizerV1 {
        x_create,
        x_delete,
        x_tokenize,
    };
    let name = c"greda_split";
    unsafe {
        ((*p_api).x_create_tokenizer)(
            p_api,
            name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::addr_of!(TOKENIZER).cast_mut(),
            None,
        )
    }
}

unsafe extern "C" fn auto_extension_entry(
    db: *mut ffi::sqlite3,
    _pz_err: *mut *mut c_char,
    _p_api: *const ffi::sqlite3_api_routines,
) -> c_int {
    unsafe { register_on_db(db) }
}

/// Install `greda_split` process-globally at load time so the v1→v2 migration —
/// which recreates `symbols_fts` with `tokenize = 'greda_split'` — succeeds on
/// the normal `schema::open` path without editing `graph.rs` / `schema.rs`.
#[ctor::ctor]
fn install_greda_split_auto_extension() {
    unsafe {
        ffi::sqlite3_auto_extension(Some(auto_extension_entry));
    }
}
