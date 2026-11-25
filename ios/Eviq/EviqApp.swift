import SwiftUI

@main
struct EviqApp: App {
    @State private var pairing = Pairing.load()
    @State private var pairError: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some Scene {
        WindowGroup {
            Group {
                if let pairing {
                    WorkspaceView(session: Session(pairing: pairing)) { forget() }
                        .id(pairing)
                        .transition(reduceMotion ? .identity : .opacity)
                } else {
                    PairView(error: pairError, pair: pair)
                        .transition(reduceMotion ? .identity : .opacity)
                }
            }
            .animation(reduceMotion ? nil : .easeOut(duration: 0.25), value: pairing)
            .preferredColorScheme(.dark)
            .tint(.white)
            .onOpenURL { pair($0.absoluteString) }
        }
    }

    private func pair(_ link: String) {
        do {
            let p = try Pairing(link: link)
            try p.save()
            pairError = nil
            pairing = p
        } catch {
            pairError = (error as? LocalizedError)?.errorDescription ?? "That pairing link did not work."
        }
    }

    private func forget() {
        Pairing.forget()
        pairing = nil
    }
}
