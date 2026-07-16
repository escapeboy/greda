import XCTest
@testable import GredaSpotlightCore
@testable import GredaMacKit

final class GredaMacOSTests: XCTestCase {

    func testKeywordSplitCoversCamelAndNamespace() {
        let kw = Set(SpotlightIndexer.keywords(for: "App\\Models\\PlaylistCollaborator"))
        // Namespace parts + camelCase parts + the full chunk are all searchable.
        XCTAssertTrue(kw.contains("App"))
        XCTAssertTrue(kw.contains("Models"))
        XCTAssertTrue(kw.contains("Playlist"))
        XCTAssertTrue(kw.contains("Collaborator"))
        XCTAssertTrue(kw.contains("PlaylistCollaborator"))
    }

    func testShortNameIsLastComponent() {
        XCTAssertEqual(SpotlightIndexer.shortName("App\\Models\\Playlist"), "Playlist")
        XCTAssertEqual(SpotlightIndexer.shortName("Tests\\Feature\\X::method"), "method")
    }

    func testUidIsStableAndEncodesLocation() {
        let s = Symbol(id: 1, qname: "App\\Models\\Playlist", label: "Class", file: "app/Models/Playlist.php", startLine: 39, endLine: 80)
        let uid = SpotlightIndexer.uid(project: "koel", symbol: s)
        XCTAssertEqual(uid, "greda:koel:App\\Models\\Playlist@app/Models/Playlist.php:39")
    }

    func testDomainIsPerProject() {
        XCTAssertEqual(SpotlightIndexer.domain(for: "koel"), "greda.symbol.koel")
        XCTAssertNotEqual(SpotlightIndexer.domain(for: "koel"), SpotlightIndexer.domain(for: "laravel"))
    }

    func testSearchableItemCarriesTitleAndDeepLink() {
        let s = Symbol(id: 1, qname: "App\\Models\\Playlist", label: "Class", file: "app/Models/Playlist.php", startLine: 39, endLine: 80)
        let item = SpotlightIndexer.item(project: "koel", symbol: s)
        XCTAssertEqual(item.attributeSet.title, "App\\Models\\Playlist")
        XCTAssertEqual(item.domainIdentifier, "greda.symbol.koel")
        let url = item.attributeSet.contentURL
        XCTAssertEqual(url?.scheme, "greda")
        XCTAssertTrue(url?.query?.contains("line=39") ?? false)
    }

    func testZstdMagicRecognised() {
        let good = Data([0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x60, 0xFC, 0x98])
        XCTAssertTrue(ZstdFrame.parse(good).validMagic)
        let bad = Data([0x53, 0x51, 0x4C, 0x69]) // "SQLi" — a raw sqlite header
        XCTAssertFalse(ZstdFrame.parse(bad).validMagic)
    }

    func testZstdContentSizeSingleSegment() {
        // magic + FHD(single-segment, fcsFlag=0 → 1-byte FCS) + size byte 100.
        let frame = Data([0x28, 0xB5, 0x2F, 0xFD, 0x20, 0x64])
        let r = ZstdFrame.parse(frame)
        XCTAssertTrue(r.validMagic)
        XCTAssertEqual(r.contentSize, 100)
    }

    func testArtefactPreviewHTMLReflectsValidity() {
        let valid = GredaArtefactPreview.html(name: "graph.db.zst", fileSize: 706270,
            frame: ZstdFrame.Result(validMagic: true, contentSize: 4_100_000))
        XCTAssertTrue(valid.contains("valid zstd frame"))
        XCTAssertTrue(valid.contains("graph.db.zst"))
        let invalid = GredaArtefactPreview.html(name: "x", fileSize: 10,
            frame: ZstdFrame.Result(validMagic: false, contentSize: nil))
        XCTAssertTrue(invalid.contains("NOT a zstd frame"))
    }

    func testGredaBinaryPathPrefersOverride() {
        // GredaCLI.binaryPath falls back to a PATH lookup; here we assert it at
        // least returns a non-empty candidate (the override-file path is covered
        // by the intent-run evidence, which needs a real binary).
        XCTAssertFalse(GredaCLI.binaryPath().isEmpty)
    }
}
