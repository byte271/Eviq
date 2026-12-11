import SwiftUI

enum Appearance: String, CaseIterable {
    case system = "System", light = "Light", dark = "Dark"

    var scheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}

struct AppearancePicker: View {
    @AppStorage("appearance") private var appearance = Appearance.system
    var body: some View {
        Picker("Appearance", selection: $appearance) {
            ForEach(Appearance.allCases, id: \.self) { item in
                Text(item.rawValue).tag(item)
            }
        }.sensoryFeedback(.selection, trigger: appearance)
    }
}

@main
struct EviqApp: App {
    @State private var remote = Remote()
    @State private var expanded = false
    @AppStorage("appearance") private var appearance = Appearance.system
    @Environment(\.scenePhase) private var phase
    @Environment(\.accessibilityReduceMotion) private var reduce

    var body: some Scene {
        WindowGroup {
            ZStack {
                switch remote.screen {
                case .intro:
                    Intro(open: $expanded) {
                        withAnimation(.settle) { remote.screen = .pair }
                    }
                    .transition(.blurReplace)
                case .pair:
                    PairPage(remote: remote)
                        .transition(reduce ? .opacity : .move(edge: .trailing).combined(with: .opacity))
                case .verifying, .success:
                    LinkConfirmation(remote: remote).transition(.opacity)
                case .chat:
                    Conversation(remote: remote).transition(.opacity)
                }
            }
            .tint(.primary)
            .preferredColorScheme(appearance.scheme)
            .onChange(of: phase, initial: true) { _, next in
                if next == .active { remote.resume() }
                if next == .background { remote.suspend() }
            }
        }
    }
}
