import Foundation
import SQLite3

/// A single indexable symbol pulled from a Greda project database.
public struct Symbol: Sendable, Equatable {
    public let id: Int64
    public let qname: String
    public let label: String
    public let file: String
    public let startLine: Int
    public let endLine: Int

    public init(id: Int64, qname: String, label: String, file: String, startLine: Int, endLine: Int) {
        self.id = id
        self.qname = qname
        self.label = label
        self.file = file
        self.startLine = startLine
        self.endLine = endLine
    }
}

/// Read-only reader over a `.greda/<project>.db` SQLite file.
///
/// Greda owns the schema (`crates/greda-core/src/schema.rs`); this reader only
/// depends on the stable `nodes` columns (qname, label, file, start_line,
/// end_line). No write path — the macOS layer never mutates the engine's store.
public final class SymbolStore {
    private var db: OpaquePointer?
    public let path: String

    public enum StoreError: Error, CustomStringConvertible {
        case open(String)
        case query(String)
        public var description: String {
            switch self {
            case .open(let m): return "cannot open project db: \(m)"
            case .query(let m): return "query failed: \(m)"
            }
        }
    }

    public init(path: String) throws {
        self.path = path
        // Read a static snapshot: `immutable=1` opens the main db file directly,
        // bypassing the WAL/-shm entirely. Indexing is a point-in-time symbol dump,
        // and a read-only connection to a WAL database otherwise fails ("unable to
        // open database file") when it cannot map a writable -shm. We never mutate
        // the engine's store, so treating it as immutable for the read is correct.
        let uri = "file:\(SymbolStore.encode(path))?mode=ro&immutable=1"
        let flags = SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX | SQLITE_OPEN_URI
        guard sqlite3_open_v2(uri, &db, flags, nil) == SQLITE_OK, db != nil else {
            let msg = db.map { String(cString: sqlite3_errmsg($0)) } ?? "unknown"
            throw StoreError.open("\(path): \(msg)")
        }
    }

    /// Percent-encode a filesystem path for a SQLite `file:` URI.
    private static func encode(_ path: String) -> String {
        var allowed = CharacterSet.urlPathAllowed
        allowed.remove(charactersIn: "?#")
        return path.addingPercentEncoding(withAllowedCharacters: allowed) ?? path
    }

    deinit {
        if let db { sqlite3_close_v2(db) }
    }

    /// Every symbol worth surfacing in Spotlight: named definitions with a real
    /// file location. Skips the bare `File`/`Module` import nodes (no line span,
    /// or the qname is just the path) — they are noise in a symbol search.
    public func symbols() throws -> [Symbol] {
        let sql = """
            SELECT id, qname, label, file, start_line, end_line
            FROM nodes
            WHERE label IN ('Class','Method','Function','Interface','Type','Enum','Trait','Struct','Constant','Property')
              AND qname <> ''
              AND file <> ''
            ORDER BY id
            """
        var stmt: OpaquePointer?
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
            throw StoreError.query(String(cString: sqlite3_errmsg(db)))
        }
        defer { sqlite3_finalize(stmt) }

        var out: [Symbol] = []
        while sqlite3_step(stmt) == SQLITE_ROW {
            let id = sqlite3_column_int64(stmt, 0)
            let qname = column(stmt, 1)
            let label = column(stmt, 2)
            let file = column(stmt, 3)
            let start = Int(sqlite3_column_int64(stmt, 4))
            let end = Int(sqlite3_column_int64(stmt, 5))
            out.append(Symbol(id: id, qname: qname, label: label, file: file, startLine: start, endLine: end))
        }
        return out
    }

    private func column(_ stmt: OpaquePointer?, _ idx: Int32) -> String {
        guard let c = sqlite3_column_text(stmt, idx) else { return "" }
        return String(cString: c)
    }
}
