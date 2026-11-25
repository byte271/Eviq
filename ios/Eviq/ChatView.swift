import SwiftUI

struct ChatView: View {
    @State var session: Session
    let unpair: () -> Void
    @State private var draft = ""
    @FocusState private var typing: Bool

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider().overlay(Look.line)
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 14) {
                        if session.items.isEmpty {
                            VStack(spacing: 14) {
                                Pip(size: 52)
                                Text("Ask for anything in this workspace.").foregroundStyle(Look.faint)
                            }
                            .frame(maxWidth: .infinity).padding(.top, 140)
                        }
                        ForEach(session.items) { item in
                            Row(item: item, session: session).id(item.id).transition(.disintegrate)
                        }
                    }
                    .padding(.horizontal, 18).padding(.vertical, 20)
                    .animation(.easeOut(duration: 0.6), value: session.items)
                }
                .scrollDismissesKeyboard(.interactively)
                .onChange(of: session.items.last) { _, last in
                    if let last { withAnimation(.easeOut(duration: 0.25)) { proxy.scrollTo(last.id, anchor: .bottom) } }
                }
            }
            composer
        }
        .background(.black)
        .task { await session.run() }
        .onChange(of: session.lostPairing) { _, lost in if lost { unpair() } }
    }

    private var header: some View {
        HStack(spacing: 10) {
            Text("Eviq").fontWeight(.semibold)
            Text(session.workspace).font(Look.mono).foregroundStyle(Look.dim).lineLimit(1).truncationMode(.head)
            Spacer(minLength: 8)
            TimelineView(.periodic(from: .now, by: 1)) { ctx in
                HStack(spacing: 6) {
                    Circle().fill(session.busy ? .white : Look.faint).frame(width: 6, height: 6)
                    Text(status(ctx.date)).font(.caption).foregroundStyle(Look.dim).monospacedDigit()
                }
            }
            Menu {
                if !session.mode.isEmpty { Text("Mode: \(session.mode)") }
                Button("Unpair this iPhone", role: .destructive, action: unpair)
            } label: {
                Image(systemName: "ellipsis").foregroundStyle(Look.dim).frame(width: 28, height: 28)
            }
        }
        .padding(.horizontal, 18).padding(.vertical, 12)
    }

    private func status(_ now: Date) -> String {
        switch session.link {
        case .connecting: return "Connecting…"
        case .offline: return "Offline"
        case .live: return session.busy ? "Working… \(Int(now.timeIntervalSince(session.started)))s" : "Idle"
        }
    }

    private var composer: some View {
        HStack(alignment: .bottom, spacing: 10) {
            TextField("Message Eviq", text: $draft, axis: .vertical)
                .lineLimit(1...6).focused($typing).padding(.vertical, 8)
            Button {
                if session.busy {
                    Task { await session.stop() }
                } else {
                    let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !text.isEmpty else { return }
                    draft = ""
                    Task { await session.send(text) }
                }
            } label: {
                Image(systemName: session.busy ? "stop.fill" : "arrow.up")
                    .font(.system(size: 14, weight: .bold)).foregroundStyle(.black)
                    .frame(width: 34, height: 34)
                    .background(.white, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            }
            .disabled(!session.busy && draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            .opacity(!session.busy && draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? 0.3 : 1)
            .accessibilityLabel(session.busy ? "Stop" : "Send")
        }
        .padding(.leading, 16).padding(.trailing, 8).padding(.vertical, 6)
        .background(Look.panel, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).stroke(typing ? Color(white: 0.4) : Look.line))
        .padding(.horizontal, 14).padding(.bottom, 8).padding(.top, 6)
    }
}

private struct Row: View {
    let item: Item
    let session: Session

    var body: some View {
        switch item.kind {
        case .user(let t):
            HStack {
                Spacer(minLength: 48)
                Text(t).padding(.horizontal, 14).padding(.vertical, 9)
                    .background(Look.raise, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
        case .text(let t):
            Text(markdown(t)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
        case .thinking(let t):
            Text(t).font(.footnote).italic().foregroundStyle(Look.faint)
        case .tool(_, let title, let summary, let failed, let running):
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Circle().fill(running ? .white : Look.faint).frame(width: 6, height: 6)
                        .opacity(running ? 0.5 : 1)
                        .animation(running ? .easeInOut(duration: 0.6).repeatForever() : .default, value: running)
                    Text(title).foregroundStyle(.white)
                }
                if let summary, !summary.isEmpty {
                    Text("└ " + summary).foregroundStyle(failed ? .white : Look.dim).underline(failed, pattern: .dot)
                        .padding(.leading, 14)
                }
            }
            .font(Look.mono)
        case .mark(let t):
            HStack(spacing: 10) {
                Rectangle().fill(Look.line).frame(height: 1)
                Text(t).font(.system(size: 11, design: .monospaced)).foregroundStyle(Look.faint).fixedSize()
                Rectangle().fill(Look.line).frame(height: 1)
            }
        case .note(let t):
            Text(t).font(.footnote).foregroundStyle(Look.dim)
        case .approval(let id, let tool, let title, let input):
            Card(kind: "Approve \(tool)") {
                Text(title).fontWeight(.semibold)
                if input.count > 2 {
                    Text(input).font(.system(size: 12, design: .monospaced)).foregroundStyle(Look.dim).lineLimit(8)
                }
                HStack(spacing: 8) {
                    Button("Allow once") { Task { await session.approve(id, "once") } }
                        .padding(.horizontal, 14).padding(.vertical, 8).buttonStyle(Solid())
                    Button("Always") { Task { await session.approve(id, "always") } }.buttonStyle(Outline())
                    Button("Deny") { Task { await session.approve(id, "deny") } }.buttonStyle(Outline())
                }
            }
        case .question(let id, let questions):
            QuestionCard(questions: questions) { answers in Task { await session.answer(id, answers) } }
        }
    }

    private func markdown(_ s: String) -> AttributedString {
        (try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
    }
}

private struct Card<Content: View>: View {
    let kind: String
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(kind.uppercased()).font(.system(size: 11, design: .monospaced)).tracking(0.8).foregroundStyle(Look.dim)
            content
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Look.panel, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(Look.line))
    }
}

private struct QuestionCard: View {
    let questions: [Question]
    let submit: ([String]) -> Void
    @State private var picked: [Set<Int>] = []
    @State private var typed: [String] = []

    var body: some View {
        Card(kind: questions.count > 1 ? "Questions" : "Question") {
            ForEach(Array(questions.enumerated()), id: \.offset) { i, q in
                VStack(alignment: .leading, spacing: 8) {
                    Text(q.question).fontWeight(.semibold)
                    if q.options.isEmpty {
                        TextField("Your answer", text: binding(i)).textFieldStyle(.plain).padding(10)
                            .overlay(RoundedRectangle(cornerRadius: 10).stroke(Look.line))
                    } else {
                        Flow(options: q.options, picked: picked.indices.contains(i) ? picked[i] : []) { o in
                            toggle(i, o, multiple: q.multiple)
                        }
                    }
                }
            }
            HStack(spacing: 8) {
                Button("Answer") { submit(answers()) }.padding(.horizontal, 14).padding(.vertical, 8).buttonStyle(Solid())
                Button("Skip") { submit(questions.map { _ in "" }) }.buttonStyle(Outline())
            }
        }
        .onAppear {
            picked = Array(repeating: [], count: questions.count)
            typed = Array(repeating: "", count: questions.count)
        }
    }

    private func binding(_ i: Int) -> Binding<String> {
        Binding(get: { typed.indices.contains(i) ? typed[i] : "" }, set: { if typed.indices.contains(i) { typed[i] = $0 } })
    }

    private func toggle(_ i: Int, _ o: Int, multiple: Bool) {
        guard picked.indices.contains(i) else { return }
        if picked[i].contains(o) { picked[i].remove(o) } else {
            if !multiple { picked[i].removeAll() }
            picked[i].insert(o)
        }
    }

    private func answers() -> [String] {
        questions.enumerated().map { i, q in
            q.options.isEmpty ? (typed.indices.contains(i) ? typed[i] : "")
                : (picked.indices.contains(i) ? picked[i] : []).sorted().map { q.options[$0] }.joined(separator: ", ")
        }
    }
}

/// Option pills that wrap onto new lines.
private struct Flow: View {
    let options: [String]
    let picked: Set<Int>
    let tap: (Int) -> Void

    var body: some View {
        Wrap(spacing: 8) {
            ForEach(Array(options.enumerated()), id: \.offset) { i, o in
                let on = picked.contains(i)
                Button(o) { tap(i) }
                    .padding(.horizontal, 13).padding(.vertical, 6)
                    .foregroundStyle(on ? .black : .white)
                    .background(on ? .white : .clear, in: Capsule())
                    .overlay(Capsule().stroke(on ? .white : Look.line))
                    .animation(.easeOut(duration: 0.15), value: on)
                    .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
    }
}

private struct Wrap: Layout {
    var spacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = arrange(width: proposal.width ?? .infinity, subviews)
        return CGSize(width: proposal.width ?? rows.map(\.width).max() ?? 0, height: rows.last.map { $0.y + $0.height } ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for row in arrange(width: bounds.width, subviews) {
            var x = bounds.minX
            for i in row.items {
                let s = subviews[i].sizeThatFits(.unspecified)
                subviews[i].place(at: CGPoint(x: x, y: bounds.minY + row.y), proposal: .unspecified)
                x += s.width + spacing
            }
        }
    }

    private func arrange(width: CGFloat, _ subviews: Subviews) -> [(items: [Int], y: CGFloat, width: CGFloat, height: CGFloat)] {
        var rows: [(items: [Int], y: CGFloat, width: CGFloat, height: CGFloat)] = []
        var cur: [Int] = [], x: CGFloat = 0, y: CGFloat = 0, h: CGFloat = 0
        for i in subviews.indices {
            let s = subviews[i].sizeThatFits(.unspecified)
            if !cur.isEmpty && x + s.width > width {
                rows.append((cur, y, x - spacing, h)); y += h + spacing
                cur = []; x = 0; h = 0
            }
            cur.append(i); x += s.width + spacing; h = max(h, s.height)
        }
        if !cur.isEmpty { rows.append((cur, y, x - spacing, h)) }
        return rows
    }
}
