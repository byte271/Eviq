import SwiftUI

struct TranscriptRow: View {
    let item: Item
    let session: Session
    @State private var confirmAlways = false

    var body: some View {
        switch item.kind {
        case .user(let t):
            HStack {
                Spacer(minLength: 48)
                Text(t).padding(.horizontal, 14).padding(.vertical, 9)
                    .background(Look.raise, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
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
                    Text(summary).foregroundStyle(failed ? .white : Look.dim).underline(failed, pattern: .dot)
                        .padding(.leading, 14)
                }
            }
            .font(Look.mono)
            .padding(.horizontal, 12).padding(.vertical, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Look.panel, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Look.line, lineWidth: 0.5))
        case .checkpoint(let n, let files):
            DisclosureGroup("Checkpoint \(n) · \(files.count) changed") {
                ForEach(files, id: \.path) { file in
                    LabeledContent(file.path, value: file.kind.capitalized).textSelection(.enabled)
                }
            }.font(.footnote.monospaced())
        case .note(let t):
            Text(t).font(.footnote).foregroundStyle(Look.dim)
        case .approval(let id, let tool, let title, let input):
            Card(kind: "Approve \(tool)") {
                Text(title).fontWeight(.semibold)
                if input.count > 2 { Details(text: input) }
                ViewThatFits(in: .horizontal) {
                    HStack { approvalActions(id) }
                    VStack(alignment: .leading) { approvalActions(id) }
                }.disabled(session.link != .live || session.replying.contains(id))
            }
        case .question(let id, let questions):
            QuestionCard(questions: questions) { answers in Task { await session.reply(id, ["answers": answers]) } }
                .disabled(session.link != .live || session.replying.contains(id))
        }
    }

    @ViewBuilder private func approvalActions(_ id: Int) -> some View {
        Button("Allow once") { Task { await session.reply(id, ["answer": "once"]) } }.buttonStyle(.borderedProminent).tint(.white).foregroundStyle(.black)
        Button("Deny") { Task { await session.reply(id, ["answer": "deny"]) } }.buttonStyle(.bordered)
        Menu {
            Button("Always allow…") { confirmAlways = true }
        } label: { Image(systemName: "ellipsis").frame(minWidth: 44, minHeight: 44) }
        .accessibilityLabel("More approval options")
        .confirmationDialog("Allow matching actions without asking again?", isPresented: $confirmAlways, titleVisibility: .visible) {
            Button("Always allow") { Task { await session.reply(id, ["answer": "always"]) } }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func markdown(_ s: String) -> AttributedString {
        (try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
    }
}

/// Raw tool input, folded away until asked for.
private struct Details: View {
    let text: String
    @State private var open = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                withAnimation(Look.spring) { open.toggle() }
            } label: {
                HStack(spacing: 4) {
                    Text("Details")
                    Image(systemName: "chevron.right").font(.system(size: 9, weight: .bold)).rotationEffect(.degrees(open ? 90 : 0))
                }
                .font(.footnote).foregroundStyle(Look.soft)
                .frame(minHeight: 44).padding(.trailing, 16).contentShape(Rectangle())
            }
            if open {
                Text(text).font(.system(size: 12, design: .monospaced)).foregroundStyle(Look.dim).lineLimit(12)
                    .textSelection(.enabled)
                    .transition(.opacity.combined(with: .move(edge: .top)))
            }
        }
    }
}

private struct Card<Content: View>: View {
    let kind: String
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(kind).font(.caption.weight(.medium)).foregroundStyle(Look.dim)
            content
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Look.panel, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).stroke(Look.line, lineWidth: 0.5))
        .shadow(color: .black.opacity(0.6), radius: 24, y: 12)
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
                            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Look.line))
                    } else {
                        Flow(options: q.options, picked: picked.indices.contains(i) ? picked[i] : []) { o in
                            toggle(i, o, multiple: q.multiple)
                        }
                    }
                }
            }
            HStack(spacing: 8) {
                Button("Answer") { submit(answers()) }.buttonStyle(Solid(compact: true))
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
