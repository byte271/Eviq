import SwiftUI
import UIKit

struct PairView: View {
    let error: String?
    let pair: (String) -> Void
    @State private var shown = false
    @State private var locked = false

    var body: some View {
        VStack(spacing: 20) {
            Spacer()
            Pip(size: 56)
            Text("Pair with your computer").font(.system(size: 24, weight: .semibold)).tracking(-0.3)
            Text("Run `eviq serve --lan`, choose Pair iPhone, and point the camera at the rings.")
                .font(.callout).foregroundStyle(Look.dim).multilineTextAlignment(.center).padding(.horizontal, 36)
            finder
            Text(error ?? " ").font(.footnote).foregroundStyle(.white).frame(minHeight: 20)
            Button("Paste link instead") { pair(UIPasteboard.general.string ?? "") }
                .font(.callout).foregroundStyle(Look.dim).buttonStyle(Outline())
            Spacer()
            Text("Pairs directly. No Eviq account required.").font(.footnote).foregroundStyle(.secondary).padding(.bottom, 12)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.black)
        .opacity(shown ? 1 : 0)
        .onAppear { withAnimation(.easeOut(duration: 0.6)) { shown = true } }
        .sensoryFeedback(.success, trigger: locked)
    }

    private var finder: some View {
        ZStack {
            if ScanView.available {
                ScanView { found in
                    locked = true
                    pair(found.link)
                }
            } else {
                Look.panel
                Text("Camera unavailable.\nPaste the link instead, or allow camera access in Settings.")
                    .font(.footnote).foregroundStyle(Look.faint).multilineTextAlignment(.center).padding(24)
            }
            Corners().stroke(.white.opacity(locked ? 1 : 0.7), style: StrokeStyle(lineWidth: 3, lineCap: .round))
                .padding(14)
                .scaleEffect(locked ? 0.92 : 1)
                .animation(.spring(duration: 0.35), value: locked)
        }
        .frame(width: 264, height: 264)
        .clipShape(RoundedRectangle(cornerRadius: 30, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 30, style: .continuous).stroke(Look.line))
        .accessibilityLabel("Camera viewfinder for the pairing code")
    }
}

/// Four corner brackets around the viewfinder.
private struct Corners: Shape {
    func path(in r: CGRect) -> Path {
        let l = min(r.width, r.height) * 0.16
        var p = Path()
        for (x, y, dx, dy) in [(r.minX, r.minY, 1.0, 1.0), (r.maxX, r.minY, -1, 1), (r.minX, r.maxY, 1, -1), (r.maxX, r.maxY, -1, -1)] {
            p.move(to: CGPoint(x: x, y: y + dy * l))
            p.addLine(to: CGPoint(x: x, y: y))
            p.addLine(to: CGPoint(x: x + dx * l, y: y))
        }
        return p
    }
}

struct Solid: ButtonStyle {
    var compact = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .padding(.horizontal, compact ? 14 : 0).padding(.vertical, compact ? 8 : 0)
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
