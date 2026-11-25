import SwiftUI

@main
struct EviqApp: App {
    @State private var pairing = Pairing.load()
    @State private var pairError: String?

    var body: some Scene {
        WindowGroup {
            Group {
                if let pairing {
                    ChatView(session: Session(pairing: pairing)) { forget() }
                        .id(pairing)
                        .transition(.disintegrate)
                } else {
                    PairView(error: pairError, pair: pair)
                        .transition(.disintegrate)
                }
            }
            .animation(.easeOut(duration: 0.6), value: pairing)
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
