import Foundation
import QuickLookUI
import UniformTypeIdentifiers
// ArtefactPreview.swift (ZstdFrame + GredaArtefactPreview) is compiled into this
// appex target directly — see project.yml — so no module import is needed.

// Quick Look preview for Greda team graph artefacts (`.greda/*.zst`), S8.
// Thin appex: parses the zstd frame header and renders the shared HTML card
// (GredaArtefactPreview) — no decompression, no engine dependency.
@available(macOS 12.0, *)
public final class GredaPreviewProvider: QLPreviewProvider, QLPreviewingController {

    public func providePreview(
        for request: QLFilePreviewRequest,
        completionHandler handler: @escaping (QLPreviewReply?, Error?) -> Void
    ) {
        let url = request.fileURL
        do {
            let handle = try FileHandle(forReadingFrom: url)
            defer { try? handle.close() }
            let head = try handle.read(upToCount: 18) ?? Data()
            let fileSize = (try? FileManager.default.attributesOfItem(atPath: url.path)[.size]) as? Int ?? 0
            let frame = ZstdFrame.parse(head)
            let html = GredaArtefactPreview.html(name: url.lastPathComponent, fileSize: fileSize, frame: frame)
            let data = Data(html.utf8)

            let reply = QLPreviewReply(
                dataOfContentType: .html,
                contentSize: CGSize(width: 640, height: 360)
            ) { reply in
                reply.title = url.lastPathComponent
                return data
            }
            handler(reply, nil)
        } catch {
            handler(nil, error)
        }
    }
}
