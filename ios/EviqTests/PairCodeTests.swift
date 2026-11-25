import Foundation
import UIKit
import XCTest
@testable import Eviq

final class PairCodeTests: XCTestCase {
    let payload: [UInt8] = {
        let head: [UInt8] = [1, 192, 168, 1, 20, 0x1C, 0xFD]
        let fingerprint: [UInt8] = (0..<32).map { (i: Int) -> UInt8 in UInt8(i * 7 + 3) }
        let token: [UInt8] = (0..<32).map { (i: Int) -> UInt8 in UInt8(255 - i * 5) }
        return head + fingerprint + token
    }()

    func testReedSolomonMatchesTheRustReference() {
        let rs = ReedSolomon()
        let code = rs.encode(payload, parity: PairCode.parityBytes)
        XCTAssertEqual(code.count, 104)
        // First parity bytes produced by src/paircode.rs for this payload.
        XCTAssertEqual(Array(code[71..<75]), Self.rustParityPrefix)
        var bad = code
        for i in stride(from: 0, to: 104, by: 7).prefix(16) { bad[i] ^= 0xA5 }
        XCTAssertEqual(rs.decode(bad, parity: PairCode.parityBytes), payload)
        for i in 0..<40 { bad[i] ^= 0x3C }
        XCTAssertNotEqual(rs.decode(bad, parity: PairCode.parityBytes), payload)
    }

    func testPayloadBecomesAPairing() throws {
        let p = try XCTUnwrap(PairCode.pairing(payload))
        XCTAssertEqual(p.host, "192.168.1.20")
        XCTAssertEqual(p.port, 7421)
        XCTAssertEqual(p.fingerprint.count, 43)
        XCTAssertEqual(p.token.count, 64)
    }

    /// Draws the code the way web/index.html does, through a tilted, stretched, rotated view with
    /// noise, then reads it back.
    func testReadsARenderedCodeThroughDistortion() throws {
        let code = ReedSolomon().encode(payload, parity: PairCode.parityBytes)
        let bits = code.flatMap { b in (0..<8).map { (b >> (7 - $0)) & 1 } }
        for (rot, sx, sy, shear) in [(0.0, 1.0, 1.0, 0.0), (0.65, 1.0, 0.82, 0.08), (2.4, 0.9, 1.0, -0.12), (4.0, 0.75, 0.95, 0.05)] {
            let img = Self.render(bits, size: 420, radius: 150, rot: rot, sx: sx, sy: sy, shear: shear)
            let p = try XCTUnwrap(PairCode.read(img), "rotation \(rot)")
            XCTAssertEqual(p, PairCode.pairing(payload))
        }
    }

    /// A screenshot of web/index.html drawing this payload's code in a phone-sized window.
    func testReadsTheCodeTheWebAppDraws() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "PairCodeScreenshot", withExtension: "png"))
        let image = try XCTUnwrap(UIImage(contentsOfFile: url.path)?.cgImage)
        var px = [UInt8](repeating: 0, count: image.width * image.height)
        let ctx = try XCTUnwrap(CGContext(data: &px, width: image.width, height: image.height, bitsPerComponent: 8,
                                          bytesPerRow: image.width, space: CGColorSpaceCreateDeviceGray(), bitmapInfo: 0))
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        XCTAssertEqual(PairCode.read(Gray(width: image.width, height: image.height, pixels: px)), PairCode.pairing(payload))
    }

    func testIgnoresFramesWithoutACode() {
        var rng = SplitMix(seed: 7)
        let noise = Gray(width: 200, height: 150, pixels: (0..<30000).map { _ in rng.unit() > 0.97 ? 255 : 10 })
        XCTAssertNil(PairCode.read(noise))
    }

    static func render(_ bits: [UInt8], size: Int, radius R: Double, rot: Double, sx: Double, sy: Double, shear: Double) -> Gray {
        // Image = c + M u, with M = rotate * shear * scale, u in units of R.
        let c: Double = Foundation.cos(rot), s: Double = Foundation.sin(rot)
        let m00: Double = R * sx * (c - s * shear), m01: Double = -R * s * sy
        let m10: Double = R * sx * (s + c * shear), m11: Double = R * c * sy
        let det: Double = m00 * m11 - m01 * m10
        let inv: [[Double]] = [[m11 / det, -m01 / det], [-m10 / det, m00 / det]]
        var rng = SplitMix(seed: 42)
        var px = [UInt8](repeating: 0, count: size * size)
        for y in 0..<size {
            for x in 0..<size {
                let dx = Double(x) - Double(size) / 2, dy = Double(y) - Double(size) / 2
                let ux = inv[0][0] * dx + inv[0][1] * dy, uy = inv[1][0] * dx + inv[1][1] * dy
                let r = (ux * ux + uy * uy).squareRoot()
                var lit = false
                var a = atan2(uy, ux) + .pi / 2
                if a < 0 { a += 2 * .pi }
                if abs(r - PairCode.finderRadius) < PairCode.finderStroke / 2 && min(a, 2 * .pi - a) > PairCode.gapHalf { lit = true }
                let i = Int(((r - 0.30) / 0.075).rounded())
                if (0..<PairCode.rings).contains(i) {
                    let n = PairCode.ringLength(i), j = Int((a / (2 * .pi) * Double(n)).rounded()) % n
                    let da = -.pi / 2 + 2 * .pi * Double(j) / Double(n), rr = PairCode.ringRadius(i)
                    let ddx = ux - rr * cos(da), ddy = uy - rr * sin(da)
                    let k = (0..<i).reduce(0) { $0 + PairCode.ringLength($1) } + j
                    if bits[k] == 1 && (ddx * ddx + ddy * ddy).squareRoot() < PairCode.dotRadius { lit = true }
                }
                let base: Double = lit ? 235 : 18
                px[y * size + x] = UInt8(max(0, min(255, base + (rng.unit() - 0.5) * 60)))
            }
        }
        for _ in 0..<150 { px[Int(rng.unit() * Double(px.count - 1))] = 255 }
        return Gray(width: size, height: size, pixels: px)
    }

    static let rustParityPrefix: [UInt8] = [17, 128, 74, 183]
}
