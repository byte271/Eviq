import XCTest
@testable import Eviq

final class PairingTests: XCTestCase {
    let fp = String(repeating: "A", count: 43)

    func testParsesTheLinkEviqServePrints() throws {
        let p = try Pairing(link: "eviq://pair?v=1&h=192.168.1.20&p=7421&f=\(fp)&t=abc123")
        XCTAssertEqual(p, Pairing(host: "192.168.1.20", port: 7421, fingerprint: fp, token: "abc123"))
        XCTAssertEqual(p.base.absoluteString, "https://192.168.1.20:7421")
        XCTAssertEqual(try Pairing(link: "eviq://pair?v=1&h=fe80::1&p=7421&f=\(fp)&t=x").base.absoluteString, "https://[fe80::1]:7421")
    }

    func testRejectsBadLinks() {
        XCTAssertThrowsError(try Pairing(link: "https://pair?v=1"))
        XCTAssertThrowsError(try Pairing(link: "eviq://pair?v=2&h=a&p=1&f=\(fp)&t=x"))
        XCTAssertThrowsError(try Pairing(link: "eviq://pair?v=1&h=a&p=99999&f=\(fp)&t=x"))
        XCTAssertThrowsError(try Pairing(link: "eviq://pair?v=1&h=a&p=7421&f=short&t=x"))
        XCTAssertThrowsError(try Pairing(link: "eviq://pair?v=1&h=a&p=7421&f=\(fp)"))
    }

    func testFingerprintMatchesTheServerEncoding() {
        // SHA-256("abc"), base64url without padding.
        XCTAssertEqual(Pairing.fingerprint(of: Data("abc".utf8)), "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0")
    }
}
