import SwiftUI

/// The whole palette: black, white and three grays.
enum Look {
    static let panel = Color(white: 0.045)
    static let raise = Color(white: 0.08)
    static let line = Color(white: 0.17)
    static let dim = Color(white: 0.55)
    static let soft = Color(white: 0.72)
    static let faint = Color(white: 0.36)
    static let mono = Font.system(size: 13, design: .monospaced)
    /// One spring for everything that moves, close to the system's own sheet and menu motion.
    static let spring = Animation.spring(response: 0.42, dampingFraction: 0.86)
}

extension View {
    /// Liquid Glass on iOS 26, a thin material with a hairline edge before that.
    @ViewBuilder func glass(_ radius: CGFloat) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        if #available(iOS 26.0, *) {
            glassEffect(.regular, in: shape)
        } else {
            background(.ultraThinMaterial, in: shape).overlay(shape.stroke(Color.white.opacity(0.12), lineWidth: 0.5))
        }
    }

    /// Sheets keep the system glass on iOS 26 and use a thin material before that.
    @ViewBuilder func glassSheet() -> some View {
        if #available(iOS 26.0, *) {
            self
        } else {
            presentationBackground(.ultraThinMaterial)
        }
    }
}

/// Pip, the same 8x8 sprite as the terminal and the web app, on a light tile.
struct Pip: View {
    var size: CGFloat = 64
    private static let rows = ["...K....", "..KKKK..", ".KWKKWK.", ".KKLLKK.", "KKWWWWKK", ".KWWWWK.", ".KWWWWK.", ".LL..LL."]

    var body: some View {
        Canvas { ctx, sz in
            let cell = sz.width / 11
            ctx.fill(Path(roundedRect: CGRect(origin: .zero, size: sz), cornerRadius: cell * 2.4), with: .color(Color(white: 0.95)))
            for (y, row) in Self.rows.enumerated() {
                for (x, c) in row.enumerated() where c != "." {
                    let shade: Color = c == "K" ? .black : c == "W" ? .white : Color(white: 0.55)
                    let r = CGRect(x: (CGFloat(x) + 1.5) * cell, y: (CGFloat(y) + 1.5) * cell, width: cell + 0.3, height: cell + 0.3)
                    ctx.fill(Path(r), with: .color(shade))
                }
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel("Pip, the Eviq penguin")
    }
}

/// Leaving views break into white particles that drift away.
struct Disintegrate: Animatable {
    var progress: Double
    var animatableData: Double {
        get { progress }
        set { progress = newValue }
    }
}

extension Disintegrate: ViewModifier {
    func body(content: Content) -> some View {
        content
            .opacity(1 - progress)
            .blur(radius: progress * 3)
            .overlay {
                if progress > 0 && progress < 1 {
                    Canvas { ctx, size in
                        var rng = SplitMix(seed: 0x9E37_79B9)
                        let count = min(600, Int(size.width * size.height / 90))
                        for _ in 0..<count {
                            let x0 = rng.unit() * size.width, y0 = rng.unit() * size.height
                            let lag = (x0 / max(size.width, 1)) * 0.35 + rng.unit() * 0.15
                            let t = max(0, min(1, (progress - lag) / (1 - lag)))
                            guard t > 0 else { continue }
                            let x = x0 + t * (40 + rng.unit() * 80), y = y0 - t * (30 + rng.unit() * 60)
                            let s = 1 + rng.unit() * 1.5
                            ctx.opacity = 1 - t
                            ctx.fill(Path(CGRect(x: x, y: y, width: s, height: s)), with: .color(.white))
                        }
                    }
                    .allowsHitTesting(false)
                }
            }
    }
}

extension AnyTransition {
    static var disintegrate: AnyTransition {
        .asymmetric(insertion: .opacity.combined(with: .offset(y: 6)),
                    removal: .modifier(active: Disintegrate(progress: 1), identity: Disintegrate(progress: 0)))
    }
}

/// Small deterministic generator, so particles keep their paths from frame to frame.
struct SplitMix {
    var state: UInt64
    init(seed: UInt64) { state = seed }
    mutating func unit() -> CGFloat {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return CGFloat((z ^ (z >> 31)) >> 11) / CGFloat(1 << 53)
    }
}
