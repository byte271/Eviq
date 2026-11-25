import SwiftUI

struct ChatView: View {
    let session: Session
    @State private var draft = ""
    @State private var sending = false
    @FocusState private var typing: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                if session.items.isEmpty {
                    welcome
                } else {
                    LazyVStack(alignment: .leading, spacing: 16) {
                        ForEach(session.items) { item in
                            TranscriptRow(item: item, session: session).id(item.id)
                                .transition(item.needsReview && !reduceMotion ? .disintegrate : .identity)
                        }
                    }.padding(18).animation(reduceMotion ? nil : .easeOut(duration: 0.24), value: session.items.count)
                }
            }
            .onChange(of: session.items.last) { _, item in
                if let item { proxy.scrollTo(item.id, anchor: .bottom) }
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .navigationTitle("Home")
        .toolbar { ToolbarItem(placement: .topBarTrailing) { ModelMenu(session: session) } }
        .safeAreaInset(edge: .bottom, spacing: 0) { composer }
        .background(Color.black)
    }

    private var welcome: some View {
        VStack(alignment: .leading, spacing: 0) {
            Label(session.connectionLabel, systemImage: session.link == .live ? "desktopcomputer" : "network")
                .font(.subheadline).foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 12) {
                Pip(size: 42).accessibilityHidden(true)
                Text(session.folder).font(.title2.weight(.semibold)).lineLimit(2)
                Text("Start a task here. Review commands and changed files in Activity.")
                    .font(.body).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            .padding(.vertical, 28)
            Divider()
            suggestion("Explore this workspace", "folder", "Explain how this workspace is organized.")
            Divider()
            suggestion("Review recent changes", "text.magnifyingglass", "Review the recent changes and point out anything that needs attention.")
        }.padding(.horizontal, 24).padding(.vertical, 12)
    }

    private func suggestion(_ title: String, _ symbol: String, _ prompt: String) -> some View {
        Button {
            if draft.isEmpty { draft = prompt }
            typing = true
        } label: {
            HStack(spacing: 12) {
                Image(systemName: symbol).frame(width: 22)
                Text(title)
                Spacer()
                Image(systemName: "arrow.up.left").font(.footnote).foregroundStyle(.secondary)
            }.padding(.vertical, 13).contentShape(Rectangle())
        }.buttonStyle(.plain).disabled(!draft.isEmpty)
        .accessibilityHint("Fills the message field without sending.")
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: 6) {
            if session.busy || session.link != .live {
                Text(session.link == .live ? "Working on your computer…" : session.connectionLabel)
                    .font(.caption).foregroundStyle(.secondary).padding(.leading, 12)
            }
            HStack(alignment: .bottom, spacing: 8) {
                TextField("Message Eviq", text: $draft, axis: .vertical)
                    .lineLimit(1...5).focused($typing)
                    .padding(.leading, 16).padding(.vertical, 12)
                Button {
                    if session.busy { Task { await session.stop() } }
                    else {
                        let original = draft
                        sending = true
                        Task {
                            if await session.send(original), draft == original { draft = "" }
                            sending = false
                        }
                    }
                } label: {
                    Image(systemName: session.busy ? "stop.fill" : "arrow.up")
                        .font(.callout.weight(.bold)).foregroundStyle(.black)
                        .frame(width: 32, height: 32).background(.white, in: Circle())
                        .frame(width: 44, height: 44)
                }
                .accessibilityLabel(session.busy ? "Stop task" : "Send message")
                .disabled(!canSubmit).opacity(canSubmit ? 1 : 0.35)
            }
            .background(Look.raise, in: RoundedRectangle(cornerRadius: 24, style: .continuous))
            .overlay { RoundedRectangle(cornerRadius: 24, style: .continuous).strokeBorder(Look.line) }
        }
        .padding(.horizontal, 14).padding(.vertical, 6)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.18), value: session.busy)
    }

    private var canSubmit: Bool {
        session.link == .live && (session.busy || (!sending && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
    }
}
