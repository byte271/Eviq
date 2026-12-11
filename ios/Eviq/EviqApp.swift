import SwiftUI

@main
struct EviqApp: App {
    @State private var remote = Remote()
    @State private var expanded = false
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
            .onChange(of: phase, initial: true) { _, next in
                if next == .active { remote.resume() }
                if next == .background { remote.suspend() }
            }
        }
    }
}
