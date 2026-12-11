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

struct Sky: View {
    @Environment(\.colorScheme) private var scheme
    var body: some View {
        GeometryReader { geo in
            Image(scheme == .dark ? "night" : "day")
                .resizable().scaledToFill()
                .frame(width: geo.size.width, height: geo.size.height, alignment: .bottom)
                .clipped()
        }.ignoresSafeArea().accessibilityHidden(true)
    }
}

struct Chrome: View {
    var body: some View {
        Image("Chrome").resizable().scaledToFit()
            .shadow(color: .black.opacity(0.22), radius: 4, y: 5)
            .accessibilityLabel("Eviq")
    }
}

struct Intro: View {
    @Binding var open: Bool
    let proceed: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduce
    @GestureState private var drag = CGSize.zero
    @State private var appeared = false
    @State private var float = false
    @State private var phrase = 0

    // Offsets relative to the launch button, in a 390-point wide scene.
    private let items: [(CGFloat, CGFloat, CGFloat, Double)] = [
        (-45,-175,106,-13), (-122,-77,51,-24), (72,-206,71,12),
        (-55,-54,49,10), (94,-102,79,-8), (7,-270,42,12),
        (-112,-244,56,17), (25,-98,42,8), (127,-262,38,-12),
        (99,-33,76,8), (-122,-148,63,-14), (18,-214,23,17)
    ]

    private func change(_ next: Bool) {
        guard open != next else { return }
        withAnimation(reduce ? .easeOut(duration: 0.16) : .spring(duration: 0.72, bounce: 0.17)) { open = next }
    }

    var body: some View {
        GeometryReader { proxy in
            let w = proxy.size.width, h = proxy.size.height
            let unit = min(w / 390, h / 740, 1.22)
            let lift = reduce ? 0 : max(-100, min(100, drag.height * 0.42))
            ZStack {
                Sky().scaleEffect(open ? 1.14 : 1, anchor: .top)
                    .offset(y: open ? 0 : lift * 0.22)
                Chrome().frame(width: w * 0.41)
                    .rotationEffect(.degrees(open || reduce ? 0 : -6))
                    .scaleEffect(open && !reduce ? 0.22 : appeared ? 1 : 0.76)
                    .blur(radius: open && !reduce ? 12 : 0)
                    .opacity(open ? 0 : 1)
                    .position(x: w / 2, y: h * (open ? 0.53 : 0.405) + lift)
                ZStack {
                    ForEach(items.indices, id: \.self) { i in
                        let item = items[i]
                        let direction: CGFloat = i.isMultiple(of: 2) ? 1 : -1
                        let bob: CGFloat = reduce ? 0 : direction * (float ? 6 : -5)
                        Group {
                            if i < 9 {
                                Image("Decal\(i)").resizable().scaledToFit()
                            } else if i == 11 {
                                Image(systemName: "sparkle").resizable().foregroundStyle(.white).aspectRatio(1, contentMode: .fit)
                            } else {
                                Text(i == 9 ? "Ship it!" : "Hello,\nworld.")
                                    .font(.system(size: 14 * unit, weight: .bold, design: .rounded))
                                    .multilineTextAlignment(.center).foregroundStyle(.black)
                                    .padding(.vertical, 8).frame(maxWidth: .infinity)
                                    .background(.white, in: RoundedRectangle(cornerRadius: 14))
                                    .overlay(RoundedRectangle(cornerRadius: 11).inset(by: 3).stroke(.black, lineWidth: 0.8))
                            }
                        }
                        .frame(width: item.2 * unit)
                        .shadow(color: .black.opacity(0.24), radius: 2, y: 3)
                        .rotationEffect(.degrees(item.3 + Double(bob) * 0.7))
                        .offset(y: bob)
                        .animation(.easeInOut(duration: 2.2 + Double(i % 4) * 0.36).repeatForever(autoreverses: true), value: float)
                        .scaleEffect(open || reduce ? 1 : 0.025)
                        .opacity(open ? 1 : 0)
                        .offset(x: open ? item.0 * unit : 0, y: open ? item.1 * unit : 0)
                        .animation(reduce ? .linear(duration: 0.16) :
                            .spring(duration: open ? 0.86 : 0.46, bounce: 0.26).delay(open ? Double(i % 7) * 0.034 : 0), value: open)
                    }
                    Button { change(false) } label: {
                        Image(systemName: "plus").font(.title2.weight(.medium))
                            .frame(width: 78 * unit, height: 78 * unit)
                            .crystal(Circle()).rotationEffect(.degrees(open ? 90 : 0))
                    }.accessibilityLabel("Back to Eviq").buttonStyle(Press())
                    .opacity(open ? 1 : 0).scaleEffect(open || reduce ? 1 : 0.4)
                }
                .position(x: w / 2 + drag.width * 0.13, y: h * 0.52 + lift)
                .allowsHitTesting(open).accessibilityHidden(!open)
                VStack(spacing: 0) {
                    Text("Work with Eviq")
                    Text("on your computer")
                    Text(["from anywhere.", "on the go.", "from your phone."][phrase])
                        .id(phrase).transition(.blurReplace)
                }
                .font(.system(size: min(32, 30 * unit), weight: .medium))
                .tracking(-0.85 * unit).multilineTextAlignment(.center)
                .opacity(open ? 1 : 0).blur(radius: open || reduce ? 0 : 10)
                .position(x: w / 2, y: h * (open ? 0.74 : 0.83))
                VStack {
                    Spacer()
                    if open {
                        Button(action: proceed) { Text("Let’s go").actionPill() }
                            .padding(.horizontal, w * 0.097).transition(.blurReplace)
                    } else {
                        Button { change(true) } label: {
                            VStack(spacing: 9) {
                                Image(systemName: "chevron.up").font(.caption.weight(.semibold))
                                Text("Swipe up to start").font(.footnote.weight(.medium))
                            }.frame(minWidth: 180, minHeight: 60).contentShape(Rectangle())
                        }.transition(.blurReplace)
                    }
                }.padding(.bottom, max(14, h * 0.032)).buttonStyle(Press())
            }
            .contentShape(Rectangle())
            .onTapGesture { if !open { change(true) } }
            .simultaneousGesture(DragGesture(minimumDistance: 10)
                .updating($drag) { value, state, _ in state = value.translation }
                .onEnded { value in
                    if value.predictedEndTranslation.height < -55 { change(true) }
                    if value.predictedEndTranslation.height > 75 { change(false) }
                })
            .animation(.settle, value: drag == .zero)
        }
        .foregroundStyle(.primary)
        .sensoryFeedback(.impact(weight: .light), trigger: open)
        .onAppear {
            withAnimation(.settle) { appeared = true }
            if !reduce { float = true }
        }
        .task(id: open) {
            while open && !reduce {
                do { try await Task.sleep(for: .seconds(3.5)) } catch { return }
                withAnimation(.smooth) { phrase = (phrase + 1) % 3 }
            }
        }
    }
}
