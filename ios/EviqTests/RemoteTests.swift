import XCTest
@testable import Eviq

final class RemoteTests: XCTestCase {
    func testVoiceSnapshotsReadEachSentenceOnce() {
        var transcript = VoiceTranscript()
        XCTAssertEqual(transcript.update("It costs 3.", final: false), "")
        XCTAssertEqual(transcript.update("It costs 3.5. Use", final: false), "It costs 3.5.")
        XCTAssertEqual(transcript.update("It costs 3.5. Use this!", final: false), "Use this!")
        XCTAssertEqual(transcript.update("It costs 3.5. Use this!", final: true), "")
        var chinese = VoiceTranscript()
        XCTAssertEqual(chinese.update("收到。接下", final: false), "收到。")
        XCTAssertEqual(chinese.update("收到。接下来", final: true), "接下来")
    }

    func testStreamingMarkdown() {
        func last(_ source: String) -> String? {
            ReplyBlock.parse(source, streaming: true).last.map { String($0.content.characters) }
        }
        XCTAssertEqual(last("Keep it **sim"), "Keep it sim")
        XCTAssertEqual(last("Keep it **simple*"), "Keep it simple")
        XCTAssertEqual(last("Keep it **simple**"), "Keep it simple")
        XCTAssertEqual(last("Use `Note"), "Use Note")
        XCTAssertEqual(last("2 * 3"), "2 * 3")
        XCTAssertEqual(last("```python\nfn(**args"), "fn(**args\n")
    }

    func testReplyLayout() {
        let blocks = ReplyBlock.parse("## Next\n\n2. **Save** now\n   - Nested\n3. Finish\n\n```swift\n    let count = 2")
        XCTAssertEqual(blocks.first?.heading, 2)
        XCTAssertEqual(blocks.map(\.marker), ["", "2.", "•", "3.", ""])
        XCTAssertEqual(blocks.map(\.depth), [0, 1, 2, 1, 0])
        XCTAssertEqual(blocks.last?.language, "swift")
        XCTAssertEqual(blocks.last.map { String($0.content.characters) }, "    let count = 2\n")
    }

    func testApprovalWithoutReasonOrPreview() throws {
        let data = Data("""
        {"title":"Review write","description":"Create a file","command":"","reason":null,
         "risk":"Medium","risk_detail":"Changes workspace files.","files":[{"full_path":"/project/notes"}],
         "network":"No additional network access requested","preview":null}
        """.utf8)
        let card = try JSONDecoder().decode(Workspace.Approval.self, from: data)
        XCTAssertNil(card.reason)
        XCTAssertEqual(card.files.first?.full_path, "/project/notes")
    }

    func testAddressScope() {
        for address in ["10.0.0.1", "172.31.255.254", "192.168.1.2", "100.64.0.1", "100.127.255.254"] {
            XCTAssertTrue(Pairing.privateHost(address))
        }
        for address in ["127.0.0.1", "100.63.0.1", "100.128.0.1", "172.32.0.1", "example.com", "10.0.0.1:80", "169.254.1.1"] {
            XCTAssertFalse(Pairing.privateHost(address))
        }
    }

    func testPairingCodeBindsHostAndCertificate() {
        let key = String(repeating: "a", count: 43)
        let qr = "eviq:1:100.77.55.2:\(key):\(key)"
        XCTAssertEqual(Pairing.scan(qr)?.pin, key)
        XCTAssertNil(Pairing.scan(qr + ":extra"))
        XCTAssertNil(Pairing.scan(String(qr.dropLast())))
        XCTAssertNil(Pairing.scan(qr.replacingOccurrences(of: "100.77.55.2", with: "8.8.8.8")))
    }

    func testFramingAcrossPartialReads() throws {
        var decoder = Frames()
        let text = Data("first\nsecond\nthird\n".utf8)
        XCTAssertTrue(try decoder.append(text.prefix(3)).isEmpty)
        XCTAssertEqual(try decoder.append(text.dropFirst(3)), ["first","second","third"].map { Data($0.utf8) })
        XCTAssertThrowsError(try decoder.append(Data(repeating: 0, count: 2_000_001)))
    }

    func testFrameLengthCountsBytes() throws {
        let frame = try XCTUnwrap(Frames.request(["text":"Café\n✓"]))
        XCTAssertEqual(frame.prefix(4).reduce(0) { $0 * 256 + Int($1) }, frame.count - 4)
        XCTAssertNil(Frames.request(["text": String(repeating: "a", count: 64000)]))
    }
}
