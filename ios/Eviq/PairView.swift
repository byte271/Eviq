import SwiftUI
import UIKit

struct PairView: View {
    let error: String?
    let pair: (String) -> Void
    @State private var shown = false

    var body: some View {
        VStack(spacing: 22) {
            Spacer()
            Pip(size: 88)
            Text("Eviq").font(.system(size: 30, weight: .semibold)).tracking(-0.4)
            Text("On your computer, run `eviq serve --lan`, then open its pairing link on this iPhone.")
                .font(.callout).foregroundStyle(Look.dim).multilineTextAlignment(.center).padding(.horizontal, 32)
            Button {
                pair(UIPasteboard.general.string ?? "")
            } label: {
                Text("Paste pairing link").font(.body.weight(.semibold)).frame(maxWidth: .infinity).padding(.vertical, 13)
            }
            .buttonStyle(Solid())
            .padding(.horizontal, 40)
            Text(error ?? " ").font(.footnote).foregroundStyle(.white).frame(minHeight: 20)
            Spacer()
            Text("No account. Nothing leaves your network.").font(.footnote).foregroundStyle(Look.faint).padding(.bottom, 12)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.black)
        .opacity(shown ? 1 : 0)
        .onAppear { withAnimation(.easeOut(duration: 0.6)) { shown = true } }
    }
}

struct Solid: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(.black)
            .background(Color(white: configuration.isPressed ? 0.8 : 1), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

struct Outline: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .padding(.horizontal, 14).padding(.vertical, 8)
            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).stroke(Look.line))
            .opacity(configuration.isPressed ? 0.6 : 1)
    }
}
