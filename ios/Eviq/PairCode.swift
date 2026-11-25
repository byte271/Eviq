import Foundation

/// Reads the ring pairing code that `eviq serve --lan` shows. The layout and error correction are
/// specified in src/paircode.rs; this is a straight port of that reference.
enum PairCode {
    static let dataBytes = 71, parityBytes = 33
    static let rings = 8
    static func ringLength(_ i: Int) -> Int { 48 + 16 * i }
    static func ringRadius(_ i: Int) -> Double { 0.30 + 0.075 * Double(i) }
    static let finderRadius = 0.95, finderStroke = 0.035, dotRadius = 0.022
    static let gapHalf = 10.0 * .pi / 180

    static func pairing(_ p: [UInt8]) -> Pairing? {
        guard p.count == dataBytes, p[0] == 1 else { return nil }
        let port = Int(p[5]) << 8 | Int(p[6])
        guard port > 0 else { return nil }
        let fingerprint = Data(p[7..<39]).base64EncodedString()
            .replacingOccurrences(of: "+", with: "-").replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
        return Pairing(host: p[1...4].map(String.init).joined(separator: "."), port: port, fingerprint: fingerprint,
                       token: p[39..<71].map { String(format: "%02x", $0) }.joined())
    }

    /// Finds the code in a grayscale frame and decodes it, or returns nil.
    static func read(_ img: Gray) -> Pairing? {
        let t = img.otsu()
        guard let ring = img.finder(above: t) else { return nil }
        var fit = Ellipse(ring, extra: [], mean: false)
        for _ in 0..<2 {
            let phi = fit.gap(in: img, above: t)
            let n = Int(Double(ring.count) / (2 * .pi - 2 * gapHalf) * 2 * gapHalf)
            let fill = (0..<max(n, 1)).map { k in
                fit.point(finderRadius, phi - gapHalf + 2 * gapHalf * (Double(k) + 0.5) / Double(max(n, 1)))
            }
            fit = Ellipse(ring, extra: fill, mean: true)
        }
        let phi = fit.gap(in: img, above: t)
        // The finder only pins the grid to within a pixel or so; settle the rest by choosing the
        // rotation and scale at which the dots read most decisively.
        func sample(_ scale: Double, _ turn: Double) -> [Double] {
            (0..<rings).flatMap { i in
                let n = ringLength(i)
                return (0..<n).map { j in
                    let p = fit.point(ringRadius(i) * scale, phi + turn + 2 * .pi * Double(j) / Double(n))
                    return img.mean3(p.x, p.y) - Double(t)
                }
            }
        }
        var tries: [(clarity: Double, levels: [Double])] = []
        for s in stride(from: 0.97, through: 1.03, by: 0.01) {
            for turn in stride(from: -0.024, through: 0.024, by: 0.003) {
                let v = sample(s, turn)
                tries.append((v.reduce(0) { $0 + abs($1) }, v))
            }
        }
        let rs = ReedSolomon()
        for (_, levels) in tries.sorted(by: { $0.clarity > $1.clarity }).prefix(4) {
            var bytes = [UInt8](repeating: 0, count: levels.count / 8)
            for (k, v) in levels.enumerated() where v > 0 { bytes[k / 8] |= 0x80 >> UInt8(k % 8) }
            if let payload = rs.decode(bytes, parity: parityBytes), let pairing = pairing(payload) { return pairing }
        }
        return nil
    }
}

/// An 8-bit grayscale frame.
struct Gray: Sendable {
    let width: Int, height: Int
    var pixels: [UInt8]

    subscript(x: Int, y: Int) -> UInt8 { pixels[y * width + x] }

    func mean3(_ x: Double, _ y: Double) -> Double {
        let cx = Int(x.rounded()), cy = Int(y.rounded())
        var sum = 0, n = 0
        for yy in (cy - 1)...(cy + 1) where yy >= 0 && yy < height {
            for xx in (cx - 1)...(cx + 1) where xx >= 0 && xx < width { sum += Int(self[xx, yy]); n += 1 }
        }
        return n == 0 ? 0 : Double(sum) / Double(n)
    }

    func otsu() -> UInt8 {
        var hist = [Int](repeating: 0, count: 256)
        for p in pixels { hist[Int(p)] += 1 }
        let total = Double(pixels.count), sumAll = hist.enumerated().reduce(0.0) { $0 + Double($1.offset * $1.element) }
        var (wB, sumB, best, pick) = (0.0, 0.0, -1.0, 128)
        for t in 0..<256 {
            wB += Double(hist[t])
            let wF = total - wB
            if wB == 0 { continue }
            if wF == 0 { break }
            sumB += Double(t * hist[t])
            let between = wB * wF * pow(sumB / wB - (sumAll - sumB) / wF, 2)
            if between > best { best = between; pick = t }
        }
        return UInt8(pick)
    }

    /// The pixels of the largest bright, thin, roughly round component: the finder circle.
    func finder(above t: UInt8) -> [(Double, Double)]? {
        var seen = [Bool](repeating: false, count: pixels.count)
        var best: [(Double, Double)]?, bestArea = 0
        var stack = [Int]()
        for start in pixels.indices where !seen[start] && pixels[start] > t {
            var comp = [(Double, Double)](), (x0, y0, x1, y1) = (Int.max, Int.max, 0, 0)
            seen[start] = true
            stack.append(start)
            while let i = stack.popLast() {
                let x = i % width, y = i / width
                comp.append((Double(x), Double(y)))
                (x0, y0, x1, y1) = (min(x0, x), min(y0, y), max(x1, x), max(y1, y))
                for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] where nx >= 0 && ny >= 0 && nx < width && ny < height {
                    let k = ny * width + nx
                    if !seen[k] && pixels[k] > t { seen[k] = true; stack.append(k) }
                }
            }
            let w = x1 - x0 + 1, h = y1 - y0 + 1
            guard w >= 40, h >= 40, Double(w) / Double(h) > 0.5, Double(w) / Double(h) < 2,
                  Double(comp.count) < 0.25 * Double(w * h), w * h > bestArea else { continue }
            best = comp
            bestArea = w * h
        }
        return best
    }
}

/// Maps code space (unit = outer radius R, y down, angle 0 = 3 o'clock) to image pixels. Fitting
/// from the finder's second moments covers scale, stretch and tilt but not strong perspective.
struct Ellipse {
    var cx = 0.0, cy = 0.0, a = 1.0, b = 0.0, d = 1.0

    init(_ ring: [(Double, Double)], extra: [(x: Double, y: Double)], mean: Bool) {
        let pts = ring + extra.map { ($0.x, $0.y) }
        if mean {
            cx = pts.reduce(0) { $0 + $1.0 } / Double(pts.count)
            cy = pts.reduce(0) { $0 + $1.1 } / Double(pts.count)
        } else {
            let xs = pts.map(\.0), ys = pts.map(\.1)
            cx = (xs.min()! + xs.max()!) / 2
            cy = (ys.min()! + ys.max()!) / 2
        }
        var (sxx, sxy, syy) = (0.0, 0.0, 0.0)
        for (x, y) in pts { sxx += (x - cx) * (x - cx); sxy += (x - cx) * (y - cy); syy += (y - cy) * (y - cy) }
        let k = 2 / Double(pts.count) / (PairCode.finderRadius * PairCode.finderRadius)
        let (m11, m12, m22) = (sxx * k, sxy * k, syy * k)
        let s = (m11 * m22 - m12 * m12).squareRoot(), t = (m11 + m22 + 2 * s).squareRoot()
        (a, b, d) = ((m11 + s) / t, m12 / t, (m22 + s) / t)
    }

    func point(_ r: Double, _ angle: Double) -> (x: Double, y: Double) {
        let ux = r * cos(angle), uy = r * sin(angle)
        return (cx + a * ux + b * uy, cy + b * ux + d * uy)
    }

    /// The angle of the dark 20-degree gap in the finder circle, which marks 12 o'clock.
    func gap(in img: Gray, above t: UInt8) -> Double {
        let steps = 720, window = Int(Double(steps) * 2 * PairCode.gapHalf / (2 * .pi))
        let lit: [Int] = (0..<steps).map { k in
            let angle = 2 * .pi * Double(k) / Double(steps)
            return [0.93, 0.95, 0.97].contains { r in
                let p = point(r, angle)
                return img.mean3(p.x, p.y) > Double(t)
            } ? 1 : 0
        }
        var sum = lit[0..<window].reduce(0, +), best = sum, at = 0
        for k in 1..<steps {
            sum += lit[(k + window - 1) % steps] - lit[k - 1]
            if sum < best { best = sum; at = k }
        }
        return 2 * .pi * (Double(at) + Double(window - 1) / 2) / Double(steps)
    }
}

/// Reed-Solomon over GF(256), polynomial 0x11d, generator 2, first root 2^0. Polynomials are
/// highest degree first.
struct ReedSolomon {
    private var exp = [UInt8](repeating: 0, count: 512), log = [UInt8](repeating: 0, count: 256)

    init() {
        var x = 1
        for i in 0..<255 {
            exp[i] = UInt8(x)
            log[x] = UInt8(i)
            x <<= 1
            if x & 0x100 != 0 { x ^= 0x11d }
        }
        for i in 255..<512 { exp[i] = exp[i - 255] }
    }

    func mul(_ a: UInt8, _ b: UInt8) -> UInt8 { a == 0 || b == 0 ? 0 : exp[Int(log[Int(a)]) + Int(log[Int(b)])] }
    func div(_ a: UInt8, _ b: UInt8) -> UInt8 { a == 0 ? 0 : exp[(Int(log[Int(a)]) + 255 - Int(log[Int(b)])) % 255] }
    func pow(_ x: UInt8, _ p: Int) -> UInt8 {
        let e = (Int(log[Int(x)]) * p) % 255
        return exp[e < 0 ? e + 255 : e]
    }
    func eval(_ p: [UInt8], _ x: UInt8) -> UInt8 { p.reduce(0) { mul($0, x) ^ $1 } }
    func polyMul(_ p: [UInt8], _ q: [UInt8]) -> [UInt8] {
        var r = [UInt8](repeating: 0, count: p.count + q.count - 1)
        for (i, a) in p.enumerated() { for (j, b) in q.enumerated() { r[i + j] ^= mul(a, b) } }
        return r
    }
    func scale(_ p: [UInt8], _ x: UInt8) -> [UInt8] { p.map { mul($0, x) } }
    static func add(_ p: [UInt8], _ q: [UInt8]) -> [UInt8] {
        let n = max(p.count, q.count)
        var r = [UInt8](repeating: 0, count: n)
        for (i, c) in p.enumerated() { r[n - p.count + i] = c }
        for (i, c) in q.enumerated() { r[n - q.count + i] ^= c }
        return r
    }

    func encode(_ data: [UInt8], parity: Int) -> [UInt8] {
        let g = (0..<parity).reduce([UInt8(1)]) { polyMul($0, [1, pow(2, $1)]) }
        var out = data + [UInt8](repeating: 0, count: parity)
        for i in data.indices where out[i] != 0 {
            let c = out[i]
            for j in 1..<g.count { out[i + j] ^= mul(g[j], c) }
        }
        out.replaceSubrange(0..<data.count, with: data)
        return out
    }

    /// Repairs up to `parity / 2` damaged bytes; nil when beyond repair.
    func decode(_ code: [UInt8], parity: Int) -> [UInt8]? {
        let synd: [UInt8] = [0] + (0..<parity).map { eval(code, pow(2, $0)) }
        var msg = code
        if synd.contains(where: { $0 != 0 }) {
            guard let loc = locator(synd, parity) else { return nil }
            let rev = Array(loc.reversed())
            let pos = (0..<msg.count).filter { eval(rev, pow(2, $0)) == 0 }.map { msg.count - 1 - $0 }
            guard pos.count == loc.count - 1 else { return nil }
            correct(&msg, synd, pos)
            guard (0..<parity).allSatisfy({ eval(msg, pow(2, $0)) == 0 }) else { return nil }
        }
        return Array(msg.prefix(code.count - parity))
    }

    /// Berlekamp-Massey.
    private func locator(_ synd: [UInt8], _ parity: Int) -> [UInt8]? {
        var loc: [UInt8] = [1], old: [UInt8] = [1]
        for k in 1...parity {
            var delta = synd[k]
            for j in 1..<max(loc.count, 1) where k - j >= 0 { delta ^= mul(loc[loc.count - 1 - j], synd[k - j]) }
            old.append(0)
            if delta != 0 {
                if old.count > loc.count {
                    let new = scale(old, delta)
                    old = scale(loc, div(1, delta))
                    loc = new
                }
                loc = Self.add(loc, scale(old, delta))
            }
        }
        guard let start = loc.firstIndex(where: { $0 != 0 }) else { return nil }
        let l = Array(loc[start...])
        return (l.count - 1) * 2 <= parity ? l : nil
    }

    /// Forney.
    private func correct(_ msg: inout [UInt8], _ synd: [UInt8], _ pos: [Int]) {
        let coef = pos.map { msg.count - 1 - $0 }
        let loc = coef.reduce([UInt8(1)]) { polyMul($0, Self.add([1], [pow(2, $1), 0])) }
        let revEval = Array(polyMul(Array(synd.reversed()), loc).suffix(loc.count))
        let x = coef.map { pow(2, $0 - 255) }
        for (i, xi) in x.enumerated() {
            let inv = div(1, xi)
            var prime: UInt8 = 1
            for (j, xj) in x.enumerated() where j != i { prime = mul(prime, 1 ^ mul(inv, xj)) }
            msg[pos[i]] ^= div(mul(xi, eval(revEval, inv)), prime)
        }
    }
}
