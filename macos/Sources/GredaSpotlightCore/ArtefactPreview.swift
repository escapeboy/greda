import Foundation

/// Preview logic for Greda team graph artefacts (`.greda/*.zst`), shared by the
/// Quick Look extension and unit tests. No decompression (a Quick Look appex is
/// sandboxed and Apple's Compression framework has no zstd): read the zstd frame
/// header for the magic + decompressed size, then render an HTML card.
public enum GredaArtefactPreview {

    public static func html(name: String, fileSize: Int, frame: ZstdFrame.Result) -> String {
        let valid = frame.validMagic
        let badge = valid ? "valid zstd frame" : "NOT a zstd frame"
        let ratio: String
        if valid, let dec = frame.contentSize, dec > 0, fileSize > 0 {
            ratio = String(format: "%.1f×", Double(dec) / Double(fileSize))
        } else {
            ratio = "—"
        }
        let decStr = frame.contentSize.map { ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) } ?? "unknown"
        let fileStr = ByteCountFormatter.string(fromByteCount: Int64(fileSize), countStyle: .file)
        let magicColor = valid ? "#1a7f37" : "#cf222e"
        return """
        <!doctype html><html><head><meta charset="utf-8"><style>
        body{font:14px -apple-system,system-ui;margin:0;padding:24px;color:#1d1d1f;background:#fff}
        @media (prefers-color-scheme:dark){body{background:#1e1e1e;color:#e8e8e8}}
        h1{font-size:17px;margin:0 0 4px} .sub{color:#888;margin:0 0 18px}
        table{border-collapse:collapse;width:100%} td{padding:6px 10px;border-bottom:1px solid #8883}
        td.k{color:#888;width:44%} .badge{color:#fff;background:\(magicColor);padding:2px 8px;border-radius:6px;font-size:12px}
        </style></head><body>
        <h1>\(name)</h1>
        <p class="sub">Greda team graph artefact &middot; <span class="badge">\(badge)</span></p>
        <table>
          <tr><td class="k">Compressed size</td><td>\(fileStr)</td></tr>
          <tr><td class="k">Decompressed size (from frame header)</td><td>\(decStr)</td></tr>
          <tr><td class="k">Compression ratio</td><td>\(ratio)</td></tr>
          <tr><td class="k">Format</td><td>zstd-compressed, index-stripped SQLite graph</td></tr>
          <tr><td class="k">Import</td><td>greda import &lt;repo&gt;</td></tr>
        </table>
        </body></html>
        """
    }
}

/// Minimal zstd frame-header reader — magic + optional Frame_Content_Size. No
/// decompression. RFC 8878 §3.1.1.
public enum ZstdFrame {
    public struct Result: Equatable {
        public let validMagic: Bool
        public let contentSize: UInt64?
        public init(validMagic: Bool, contentSize: UInt64?) {
            self.validMagic = validMagic; self.contentSize = contentSize
        }
    }

    public static func parse(_ data: Data) -> Result {
        let bytes = [UInt8](data)
        guard bytes.count >= 5,
              bytes[0] == 0x28, bytes[1] == 0xB5, bytes[2] == 0x2F, bytes[3] == 0xFD else {
            return Result(validMagic: false, contentSize: nil)
        }
        let fhd = bytes[4]
        let fcsFlag = (fhd >> 6) & 0x3           // Frame_Content_Size_flag
        let singleSegment = (fhd >> 5) & 0x1     // Single_Segment_flag
        let didFieldSize = didSize(fhd & 0x3)    // Dictionary_ID_flag → bytes

        let fcsSize: Int
        switch fcsFlag {
        case 0: fcsSize = singleSegment == 1 ? 1 : 0
        case 1: fcsSize = 2
        case 2: fcsSize = 4
        default: fcsSize = 8
        }
        // Window_Descriptor present iff Single_Segment_flag == 0.
        var idx = 5 + (singleSegment == 1 ? 0 : 1) + didFieldSize
        guard fcsSize > 0, bytes.count >= idx + fcsSize else {
            return Result(validMagic: true, contentSize: nil)
        }
        var value: UInt64 = 0
        for i in 0..<fcsSize { value |= UInt64(bytes[idx + i]) << (8 * i) }
        if fcsFlag == 1 { value += 256 } // the 2-byte form stores (size - 256)
        idx += fcsSize
        return Result(validMagic: true, contentSize: value)
    }

    private static func didSize(_ flag: UInt8) -> Int {
        switch flag { case 0: return 0; case 1: return 1; case 2: return 2; default: return 4 }
    }
}
