import SwiftUI
import CoreHaptics

extension Animation {
    static let settle = Animation.spring(duration: 0.48, bounce: 0.13)
}

struct Press: ButtonStyle {
    @Environment(\.accessibilityReduceMotion) private var reduce
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed && !reduce ? 0.94 : 1)
            .opacity(configuration.isPressed ? 0.76 : 1)
            .animation(.spring(duration: 0.26, bounce: 0.18), value: configuration.isPressed)
    }
}

extension View {
    @ViewBuilder func crystal<S: Shape>(_ shape: S) -> some View {
        if #available(iOS 26, *) {
            glassEffect(.regular, in: shape)
        } else {
            background(.ultraThinMaterial, in: shape)
                .overlay(shape.stroke(.primary.opacity(0.10), lineWidth: 0.6))
        }
    }

    func actionPill() -> some View {
        font(.headline).frame(maxWidth: .infinity).frame(height: 58)
            .foregroundStyle(Color(uiColor: .systemBackground))
            .background(Color.primary, in: Capsule())
    }
}

@MainActor
final class Touch {
    static let shared = Touch()
    private var engine: CHHapticEngine?

    func paired() {
        guard CHHapticEngine.capabilitiesForHardware().supportsHaptics else { return }
        do {
            let engine = try CHHapticEngine()
            self.engine = engine
            engine.isAutoShutdownEnabled = true
            try engine.start()
            let events = [1.0, 0.78, 0.5, 0.31, 0.18].enumerated().map { index, strength in
                CHHapticEvent(eventType: .hapticTransient, parameters: [
                    .init(parameterID: .hapticIntensity, value: Float(strength)),
                    .init(parameterID: .hapticSharpness, value: Float(0.72 - 0.11 * Double(index)))
                ], relativeTime: [0.0, 0.08, 0.19, 0.33, 0.51][index])
            }
            let pattern = try CHHapticPattern(events: events, parameters: [])
            try engine.makePlayer(with: pattern).start(atTime: CHHapticTimeImmediate)
        } catch {
            UINotificationFeedbackGenerator().notificationOccurred(.success)
        }
    }
}

struct EviqMark: View {
    var body: some View {
        Image("Mark").resizable().scaledToFit()
            .shadow(color: .black.opacity(0.13), radius: 7, y: 3)
            .accessibilityLabel("Eviq")
    }
}

struct Intro: View {
    @Binding var open: Bool
    let proceed: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduce
    @GestureState(resetTransaction: Transaction(animation: .spring(duration: 0.62, bounce: 0.12)))
    private var drag = CGSize.zero
    @State private var appeared = false
    @State private var phrase = 0

    nonisolated static func pullTarget(translation: CGSize, projectedY: CGFloat, travel: CGFloat) -> Bool? {
        let dy = translation.height
        let distance = abs(dy)
        // A flick can finish a deliberate pull, but momentum alone cannot open the orb.
        guard distance >= travel * 0.30, distance > abs(translation.width) else { return nil }
        let continues = projectedY.sign == dy.sign && abs(projectedY) >= travel * 0.52
        guard distance >= travel * 0.42 || continues else { return nil }
        return dy < 0
    }

    private func change(_ next: Bool) {
        guard open != next else { return }
        withAnimation(reduce ? .easeOut(duration: 0.16) : .spring(duration: 0.72, bounce: 0.09)) {
            open = next
        }
    }

    var body: some View {
        GeometryReader { proxy in
            let w = proxy.size.width, h = proxy.size.height
            let travel = h * 0.51
            let unit = min(w / 390, h / 740, 1.22)
            let progress = min(1, max(0, (open ? 1 : 0) - drag.height / travel))
            let center = CGPoint(x: w / 2, y: h * 0.466)

            ZStack {
                Atmosphere()
                EviqMark()
                    .frame(width: w * 0.34)
                    .scaleEffect(appeared || reduce ? 1 : 0.94)
                    .opacity(appeared || reduce ? 1 : 0)
                    .blur(radius: reduce ? 0 : progress * 12)
                    .opacity(max(0, 1 - progress * 1.75))
                    .position(x: w / 2, y: h * 0.414)

                Stickers(expanded: open, unit: unit)
                    .opacity(min(1, progress * 1.55))
                    .offset(y: open ? -drag.height * 0.19 : 0)
                    .position(center)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)

                GlassOrb(progress: progress, sideways: reduce ? 0 : drag.width, unit: unit)
                    .offset(y: appeared || reduce ? 0 : h * 0.12)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                if open {
                    Color.clear.frame(width: 80 * unit, height: 80 * unit).contentShape(Circle())
                        .onTapGesture { change(false) }
                        .accessibilityElement()
                        .accessibilityLabel("Back to Eviq")
                        .accessibilityAddTraits(.isButton)
                        .accessibilityAction { change(false) }
                        .position(center)
                }

                VStack(spacing: 0) {
                    Text("Work with Eviq")
                    Text("on your computer")
                    Text(["from anywhere.", "on the go.", "from your phone."][phrase])
                        .id(phrase).transition(.blurReplace)
                }
                .font(.system(size: min(32, 30 * unit), weight: .medium))
                .tracking(-0.85 * unit).multilineTextAlignment(.center)
                .blur(radius: open || reduce ? 0 : 7)
                .offset(y: open || reduce ? 0 : 14)
                .opacity(open ? 1 : 0)
                .animation(reveal, value: open)
                .opacity(max(0, 1 - max(0, drag.height) / (travel * 0.4)))
                .position(x: w / 2, y: h * 0.708)
                .accessibilityHidden(!open)

                Group {
                    if !open {
                        Text("Swipe up to start").font(.footnote.weight(.medium))
                            .frame(minWidth: 190, minHeight: 64).contentShape(Rectangle())
                            .accessibilityAddTraits(.isButton)
                            .accessibilityAction { change(true) }
                            .opacity(appeared ? max(0, 1 - progress * 5) : 0)
                            .transition(.opacity)
                    } else {
                        Button(action: proceed) { Text("Let’s go").actionPill() }
                            .padding(.horizontal, w * 0.115)
                            .opacity(max(0, 1 - max(0, drag.height) / (travel * 0.4)))
                            .transition((reduce ? AnyTransition.opacity : .offset(y: 18).combined(with: .opacity))
                                .animation(reveal))
                    }
                }
                .buttonStyle(Press())
                .position(x: w / 2, y: h - max(48, h * 0.08))
            }
            .contentShape(Rectangle())
            .overlay {
                if !open { Color.clear.contentShape(Rectangle()).onTapGesture { change(true) } }
            }
            .simultaneousGesture(DragGesture(minimumDistance: 4, coordinateSpace: .local)
                .updating($drag) { value, state, transaction in
                    transaction.animation = nil
                    if !reduce { state = value.translation }
                }
                .onEnded { value in
                    if let target = Self.pullTarget(translation: value.translation,
                                                    projectedY: value.predictedEndTranslation.height,
                                                    travel: travel) {
                        change(target)
                    }
                })
        }
        .foregroundStyle(.primary)
        .sensoryFeedback(.impact(weight: .light), trigger: open)
        .onAppear {
            withAnimation(reduce || open ? nil : .smooth(duration: 0.78)) { appeared = true }
        }
        .task(id: open && !reduce) {
            while open && !reduce {
                do { try await Task.sleep(for: .seconds(3.5)) } catch { return }
                withAnimation(.smooth) { phrase = (phrase + 1) % 3 }
            }
        }
    }

    private var reveal: Animation {
        reduce ? .easeOut(duration: 0.16) : .smooth(duration: 0.4).delay(open ? 0.23 : 0)
    }
}

struct Atmosphere: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        GeometryReader { geo in
            if scheme == .dark {
                RadialGradient(colors: [Color(red: 0.065, green: 0.105, blue: 0.16), .black],
                               center: .bottom, startRadius: 0, endRadius: geo.size.height * 0.68)
            } else {
                Image("day").resizable().scaledToFill()
                    .frame(width: geo.size.width, height: geo.size.height)
                    .clipped()
                    .overlay(alignment: .bottom) {
                        LinearGradient(colors: [.clear, .white.opacity(0.54)], startPoint: .top, endPoint: .bottom)
                            .frame(height: geo.size.height * 0.37)
                    }
            }
        }.ignoresSafeArea().accessibilityHidden(true)
    }
}

// One continuous surface, from the horizon to the small glass button.
private struct GlassOrb: View, Animatable {
    var progress: CGFloat
    var sideways: CGFloat
    let unit: CGFloat
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceMotion) private var reduce

    var animatableData: AnimatablePair<CGFloat, CGFloat> {
        get { AnimatablePair(progress, sideways) }
        set { progress = newValue.first; sideways = newValue.second }
    }

    var body: some View {
        GeometryReader { geo in
            let w = geo.size.width, h = geo.size.height
            let t = reduce ? (progress < 0.5 ? 0.0 : 1.0) : min(1, max(0, progress))
            let blend = t * t * (3 - 2 * t)
            let diameter = w * 1.18 * (1 - blend) + 80 * unit * blend
            let dx = min(w * 0.3, max(-w * 0.3, sideways * 0.72))
            let highlight = sin(.pi * t)
            let dark = scheme == .dark
            ZStack {
                Image(dark ? "LunarGlass" : "SolarGlass")
                    .resizable()
                    .rotationEffect(.degrees(Double(dx / 5)))
                    .shadow(color: .black.opacity(0.16), radius: 5, y: 5)
                Circle()
                    .fill(RadialGradient(colors: [.white.opacity(0.23), .white.opacity(0.5),
                        .cyan.opacity(0.18), .blue.opacity(0.72), .indigo.opacity(0.42), .clear],
                        center: .center, startRadius: 0, endRadius: diameter * 0.25))
                    .frame(width: diameter * 0.5)
                    .scaleEffect(y: 0.66)
                    .offset(x: dx * 0.25, y: -diameter * 0.32)
                    .opacity(highlight * (dark ? 0.54 : 0.92))
                Image(systemName: "plus").font(.system(size: 21 * unit, weight: .medium))
                    .opacity(max(0, 1 - (1 - t) * 5))
            }
            .frame(width: diameter, height: diameter)
            .clipShape(Circle())
            .shadow(color: .black.opacity(0.16 * blend), radius: 3, y: 3)
            .position(x: w / 2 + dx, y: h * (0.976 - 0.51 * t))
            .opacity(reduce ? abs(2 * progress - 1) : 1)
        }
    }
}

private struct Stickers: View {
    let expanded: Bool
    let unit: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduce
    @State private var drift = false

    private let items: [(x: CGFloat, y: CGFloat, width: CGFloat, tilt: Double)] = [
        (-34,-165,108,-13), (-119,-69,50,-17), (72,-193,74,14),
        (-53,-48,47,8), (111,-104,84,-4), (3,-249,40,13),
        (-109,-223,58,13), (25,-92,43,12), (124,-250,40,-15),
        (101,-22,77,9), (-128,-141,66,-13), (19,-198,20,15)
    ]

    var body: some View {
        ZStack {
            ForEach(items.indices, id: \.self) { i in
                let item = items[i]
                let direction: CGFloat = i.isMultiple(of: 2) ? 1 : -1
                let bob = reduce ? 0 : direction * (drift ? 6 : -5)
                sticker(i)
                    .frame(width: item.width * unit)
                    .shadow(color: .black.opacity(0.22), radius: 2, y: 3)
                    .rotationEffect(.degrees(item.tilt + Double(bob) * 0.7))
                    .offset(x: bob * 0.6, y: bob)
                    .animation(.easeInOut(duration: 2.2 + Double(i % 4) * 0.36).repeatForever(), value: drift)
                    .scaleEffect(expanded || reduce ? 1 : 0.1)
                    .rotationEffect(.degrees(expanded || reduce ? 0 : -item.tilt * 3))
                    .opacity(expanded ? 1 : 0)
                    .offset(x: expanded || reduce ? item.x * unit : 0, y: expanded || reduce ? item.y * unit : 0)
                    .animation(reduce ? .linear(duration: 0.16) :
                        .spring(duration: expanded ? 1.12 : 0.44, bounce: 0.24)
                        .delay(expanded ? 0.56 + Double(i % 5) * 0.053 : 0), value: expanded)
            }
        }
        .onAppear { if !reduce { drift = true } }
    }

    @ViewBuilder private func sticker(_ index: Int) -> some View {
        if index < 9 {
            Image("Decal\(index)").resizable().scaledToFit()
        } else if index == 11 {
            Image(systemName: "sparkle").resizable().foregroundStyle(.white).aspectRatio(1, contentMode: .fit)
        } else {
            Text(index == 9 ? "Ship it!" : "Hello,\nworld.")
                .font(.system(size: 14 * unit, weight: .bold, design: .rounded))
                .multilineTextAlignment(.center).foregroundStyle(.black)
                .padding(.vertical, 8).frame(maxWidth: .infinity)
                .background(.white, in: RoundedRectangle(cornerRadius: 14))
                .overlay(RoundedRectangle(cornerRadius: 11).inset(by: 3).stroke(.black, lineWidth: 0.8))
        }
    }
}
