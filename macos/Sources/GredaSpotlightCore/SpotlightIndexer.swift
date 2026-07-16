import Foundation
import CoreSpotlight
import UniformTypeIdentifiers

/// Indexes Greda symbols into Core Spotlight and queries them back.
///
/// This is the S8 headline capability: after `index`, a symbol from a repo that
/// is **not open** (no editor, no Greda window) is found from the system search,
/// because the Core Spotlight index is a persistent, process-independent store
/// owned by the app's bundle. `⌘Space` and `CSSearchQuery` read the same index.
///
/// Cross-repo is modelled with one `domainIdentifier` per project
/// (`greda.symbol.<project>`), so a single query spans every indexed repo and a
/// repo can be re-indexed or deleted in isolation.
public final class SpotlightIndexer {

    /// Bundle-owned named index. When the host .app is installed, items indexed
    /// here surface in ⌘Space; the same index is queryable headlessly here.
    public static let indexName = "greda-symbols"

    private let index: CSSearchableIndex

    public init() {
        self.index = CSSearchableIndex(name: SpotlightIndexer.indexName)
    }

    /// Domain identifier for a project — the unit of cross-repo isolation.
    public static func domain(for project: String) -> String {
        "greda.symbol.\(project)"
    }

    /// Stable unique id: survives re-index, encodes the deep-link target.
    public static func uid(project: String, symbol: Symbol) -> String {
        "greda:\(project):\(symbol.qname)@\(symbol.file):\(symbol.startLine)"
    }

    /// Build one CSSearchableItem for a symbol.
    static func item(project: String, symbol: Symbol) -> CSSearchableItem {
        let attrs = CSSearchableItemAttributeSet(contentType: UTType.sourceCode)
        attrs.title = symbol.qname
        attrs.displayName = shortName(symbol.qname)
        attrs.contentDescription = "\(symbol.label) · \(symbol.file):\(symbol.startLine)  [\(project)]"
        attrs.keywords = keywords(for: symbol.qname) + [project, symbol.label]
        attrs.identifier = uid(project: project, symbol: symbol)
        // Deep link the macOS app / editor opens (S8 editor deep links).
        var comps = URLComponents()
        comps.scheme = "greda"
        comps.host = "open"
        comps.queryItems = [
            .init(name: "project", value: project),
            .init(name: "file", value: symbol.file),
            .init(name: "line", value: String(symbol.startLine)),
        ]
        attrs.contentURL = comps.url

        let item = CSSearchableItem(
            uniqueIdentifier: uid(project: project, symbol: symbol),
            domainIdentifier: domain(for: project),
            attributeSet: attrs
        )
        return item
    }

    /// Index every symbol of a project. Batched so a large repo does not build one
    /// giant array of live items (mirrors the engine's streaming discipline).
    public func index(project: String, symbols: [Symbol], batchSize: Int = 500) throws {
        var offset = 0
        while offset < symbols.count {
            let slice = symbols[offset ..< min(offset + batchSize, symbols.count)]
            let items = slice.map { SpotlightIndexer.item(project: project, symbol: $0) }
            try runBlocking { done in
                self.index.indexSearchableItems(items) { err in done(err) }
            }
            offset += batchSize
        }
    }

    /// Drop a project's items — re-index in isolation, no cross-repo bleed.
    public func purge(project: String) throws {
        try runBlocking { done in
            self.index.deleteSearchableItems(withDomainIdentifiers: [SpotlightIndexer.domain(for: project)]) { err in done(err) }
        }
    }

    /// Drop the entire greda index.
    public func purgeAll() throws {
        try runBlocking { done in
            self.index.deleteAllSearchableItems { err in done(err) }
        }
    }

    public struct Hit: Sendable {
        public let uid: String
        public let title: String
        public let domain: String
        public let description: String
    }

    /// Query the Spotlight index for `text` across ALL indexed projects.
    ///
    /// Uses `CSSearchQuery` — the same index ⌘Space reads. A match on title or
    /// keywords (the camel/snake-split qname) returns the symbol regardless of
    /// which repo it came from or whether that repo is open.
    public func query(_ text: String, limit: Int = 20) throws -> [Hit] {
        let escaped = text.replacingOccurrences(of: "\"", with: "")
        // Case/diacritic-insensitive substring match on the searchable attributes.
        let qs = "(title == \"*\(escaped)*\"cd) || (keywords == \"*\(escaped)*\"cd) || (displayName == \"*\(escaped)*\"cd)"
        let context = CSSearchQueryContext()
        context.fetchAttributes = ["title", "displayName", "contentDescription", "domainIdentifier"]

        let query = CSSearchQuery(queryString: qs, queryContext: context)
        var hits: [Hit] = []
        let lock = NSLock()

        query.foundItemsHandler = { items in
            lock.lock()
            for it in items {
                let a = it.attributeSet
                hits.append(Hit(
                    uid: it.uniqueIdentifier,
                    title: a.title ?? "",
                    domain: it.domainIdentifier ?? "",
                    description: a.contentDescription ?? ""
                ))
            }
            lock.unlock()
        }

        try runBlocking { done in
            query.completionHandler = { err in done(err) }
            query.start()
        }
        return Array(hits.prefix(limit))
    }

    // MARK: - helpers

    /// Turn a completion-handler API into a blocking call for the CLI. Rethrows
    /// the API's own error so callers see the real Spotlight failure verbatim.
    private func runBlocking(_ body: (@escaping (Error?) -> Void) -> Void) throws {
        let sem = DispatchSemaphore(value: 0)
        var captured: Error?
        body { err in
            captured = err
            sem.signal()
        }
        sem.wait()
        if let captured { throw captured }
    }

    /// Last path-ish component of a fully-qualified name, for the display name.
    static func shortName(_ qname: String) -> String {
        let seps = CharacterSet(charactersIn: "\\/.:")
        let parts = qname.components(separatedBy: seps).filter { !$0.isEmpty }
        return parts.last ?? qname
    }

    /// Split a qname into searchable tokens: namespace separators + camelCase +
    /// snake_case boundaries. So `App\Models\PlaylistCollaborator` yields
    /// App, Models, Playlist, Collaborator, PlaylistCollaborator — and a ⌘Space
    /// query for "Collaborator" hits it.
    static func keywords(for qname: String) -> [String] {
        var tokens: Set<String> = []
        let seps = CharacterSet(charactersIn: "\\/.:_-")
        for chunk in qname.components(separatedBy: seps) where !chunk.isEmpty {
            tokens.insert(chunk)
            // camelCase / PascalCase split
            var current = ""
            for ch in chunk {
                if ch.isUppercase, !current.isEmpty {
                    tokens.insert(current)
                    current = String(ch)
                } else {
                    current.append(ch)
                }
            }
            if !current.isEmpty { tokens.insert(current) }
        }
        return Array(tokens)
    }
}
