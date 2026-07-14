//! JSON-RPC / LSP base-protocol framing: `Content-Length` headers over a byte
//! stream. This is the wire layer beneath `lsp-types`; it is deliberately free
//! of any process or `lsp-types` dependency so it is unit-testable in CI with no
//! language server installed.

use std::io::{self, BufRead, Write};

/// Write one LSP message: the `Content-Length` header block followed by `body`.
///
/// `body` is the already-serialised JSON-RPC payload (an envelope with
/// `jsonrpc`, and `id`/`method`/`params`/`result` as appropriate).
pub fn write_message<W: Write>(w: &mut W, body: &[u8]) -> io::Result<()> {
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(body)?;
    w.flush()
}

/// Serialise `value` and frame it in one call.
pub fn write_value<W: Write>(w: &mut W, value: &serde_json::Value) -> io::Result<()> {
    let body = serde_json::to_vec(value)?;
    write_message(w, &body)
}

/// Read exactly one framed message from `r`, returning its raw JSON body.
///
/// Returns `Ok(None)` on a clean EOF at a message boundary (the server closed
/// its stdout). Parses headers case-insensitively and tolerates any additional
/// headers, keying only on `Content-Length`.
pub fn read_message<R: BufRead>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();

    loop {
        line.clear();
        let n = r.read_line(&mut line)?;
        if n == 0 {
            // EOF. Clean only if we were between messages (no header seen yet).
            return match content_length {
                None => Ok(None),
                Some(_) => Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof inside message header",
                )),
            };
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break; // end of header block
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length =
                Some(val.trim().parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "bad Content-Length")
                })?);
        }
    }

    let len = content_length
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    #[test]
    fn round_trips_a_single_message() {
        let msg = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize"});
        let mut buf = Vec::new();
        write_value(&mut buf, &msg).unwrap();

        // Header is present and well-formed.
        let text = String::from_utf8(buf.clone()).unwrap();
        assert!(text.starts_with("Content-Length: "));
        assert!(text.contains("\r\n\r\n"));

        let mut r = BufReader::new(&buf[..]);
        let body = read_message(&mut r).unwrap().unwrap();
        let back: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn reads_two_messages_back_to_back() {
        let a = serde_json::json!({"id":1});
        let b = serde_json::json!({"id":2,"result":{"ok":true}});
        let mut buf = Vec::new();
        write_value(&mut buf, &a).unwrap();
        write_value(&mut buf, &b).unwrap();

        let mut r = BufReader::new(&buf[..]);
        let ra: serde_json::Value =
            serde_json::from_slice(&read_message(&mut r).unwrap().unwrap()).unwrap();
        let rb: serde_json::Value =
            serde_json::from_slice(&read_message(&mut r).unwrap().unwrap()).unwrap();
        assert_eq!(ra, a);
        assert_eq!(rb, b);
        // Third read hits clean EOF.
        assert!(read_message(&mut r).unwrap().is_none());
    }

    #[test]
    fn header_name_is_case_insensitive_and_extra_headers_ignored() {
        let body = br#"{"ok":1}"#;
        let framed = format!(
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        let mut wire = framed.into_bytes();
        wire.extend_from_slice(body);

        let mut r = BufReader::new(&wire[..]);
        let got = read_message(&mut r).unwrap().unwrap();
        assert_eq!(got, body);
    }

    #[test]
    fn utf8_body_length_is_bytes_not_chars() {
        // A multi-byte body must be framed by byte length, not char count.
        let msg = serde_json::json!({"s":"café — π"});
        let mut buf = Vec::new();
        write_value(&mut buf, &msg).unwrap();
        let mut r = BufReader::new(&buf[..]);
        let back: serde_json::Value =
            serde_json::from_slice(&read_message(&mut r).unwrap().unwrap()).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn missing_content_length_is_an_error() {
        let wire = b"X-Foo: bar\r\n\r\n";
        let mut r = BufReader::new(&wire[..]);
        assert!(read_message(&mut r).is_err());
    }

    #[test]
    fn clean_eof_between_messages_is_none() {
        let empty: &[u8] = b"";
        let mut r = BufReader::new(empty);
        assert!(read_message(&mut r).unwrap().is_none());
    }
}
