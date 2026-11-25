import XCTest
@testable import Eviq

@MainActor final class ActivityTests: XCTestCase {
    private func session() -> Session { Session(pairing: Pairing(host: "localhost", port: 1, fingerprint: "", token: "")) }

    func testFindsAFileInItsCheckpointWithoutIndexingRawApprovalInput() {
        let s = session()
        s.apply(["type": "checkpoint", "n": 4, "changes": [["kind": "added", "path": "src/Parser.swift"]]])
        s.apply(["type": "approval", "id": 1, "title": "Build", "tool": "shell", "input": ["private": "Parser.swift"]])
        let matches = Item.matching(s.items, query: "parser CHECKPOINT")
        XCTAssertEqual(matches.map(\.id), [s.items[0].id])
        XCTAssertEqual(Item.matching(s.items, query: "Parser.swift").count, 1)
        XCTAssertTrue(Item.matching(s.items, query: "  ").isEmpty)
    }

    func testResolvedRequestsCannotBeActedOnFromSearchOrActivity() {
        let s = session()
        s.apply(["type": "approval", "id": 7, "title": "Compile", "tool": "shell"])
        s.apply(["type": "question", "id": 8, "questions": [["question": "Continue?"]]])
        XCTAssertEqual(s.items.filter(\.needsReview).count, 2)
        s.apply(["type": "replied", "id": 7])
        XCTAssertTrue(Item.matching(s.items, query: "compile").isEmpty)
        s.apply(["type": "interrupted"])
        XCTAssertFalse(s.items.contains(where: \.needsReview))
    }

    func testSearchUsesRecentFirstAndHidesThinking() {
        let items = [Item(kind: .text("Review parser")), Item(kind: .thinking("parser")), Item(kind: .user("Parser test"))]
        XCTAssertEqual(Item.matching(items, query: " PaRsEr ").map(\.id), [items[2].id, items[0].id])
    }

    func testReplayDoesNotEnableControlsUntilTheComputerIsReady() {
        let s = session()
        s.apply(["type": "busy", "prompt": "Review the changes"])
        XCTAssertEqual(s.link, .connecting)
        s.apply(["type": "ready", "state": ["workspace": "/project/Atlas", "mode": "guarded", "busy": false]])
        XCTAssertEqual(s.link, .live)
        XCTAssertFalse(s.busy)
        XCTAssertEqual(s.folder, "Atlas")
    }
}
