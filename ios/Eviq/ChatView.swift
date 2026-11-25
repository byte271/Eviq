import SwiftUI

struct ChatView: View {
    @State var session: Session
    let unpair: () -> Void
    @State private var draft = ""
    @State private var settings = false
    // Remembered so the sheet opens at its settled height instead of growing into it.
    @AppStorage("sheetHeight") private var sheetHeight: Double = 460
    @State private var sheetExpanded = false
    @FocusState private var typing: Bool

    private var empty: Bool { draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 16) {
                    if session.items.isEmpty {
                        VStack(spacing: 12) {
                            Pip(size: 56)
                            Text("What should we build?").font(.title3.weight(.semibold)).padding(.top, 6)
                            Text("Eviq works in this folder and asks before anything risky.")
                                .font(.subheadline).foregroundStyle(Look.dim).multilineTextAlignment(.center)
                        }
                        .frame(maxWidth: .infinity).padding(.top, 150).padding(.horizontal, 24)
                        .transition(.opacity.combined(with: .scale(scale: 0.96)))
                    }
                    ForEach(session.items) { item in
                        Row(item: item, session: session).id(item.id).transition(.disintegrate)
                    }
                }
                .padding(.horizontal, 18).padding(.vertical, 20)
                .animation(Look.spring, value: session.items)
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: session.items.last) { _, last in
                if let last { withAnimation(Look.spring) { proxy.scrollTo(last.id, anchor: .bottom) } }
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) { header }
        .safeAreaInset(edge: .bottom, spacing: 0) { composer }
        .background(.black)
        .task { await session.run() }
        .onChange(of: session.lostPairing) { _, lost in if lost { unpair() } }
        .sheet(isPresented: $settings) {
            let rest = PresentationDetent.height(CGFloat(sheetHeight))
            SettingsSheet(session: session, unpair: unpair, height: Binding(get: { CGFloat(sheetHeight) }, set: { sheetHeight = Double($0) }))
                .presentationDetents([rest, .large], selection: Binding(
                    get: { sheetExpanded ? .large : rest },
                    set: { sheetExpanded = $0 == .large }
                ))
                .presentationDragIndicator(.visible)
                .presentationCornerRadius(32)
                .glassSheet()
        }
    }

    private var header: some View {
        HStack(spacing: 10) {
            Pip(size: 22)
            Text("Eviq").fontWeight(.semibold)
            Text(URL(fileURLWithPath: session.workspace).lastPathComponent).font(.footnote).foregroundStyle(Look.dim).lineLimit(1)
            Spacer(minLength: 8)
            TimelineView(.periodic(from: .now, by: 1)) { ctx in
                HStack(spacing: 6) {
                    Circle().fill(session.busy ? .white : Look.faint).frame(width: 6, height: 6)
                    Text(status(ctx.date)).font(.caption).foregroundStyle(Look.dim).monospacedDigit()
                        .contentTransition(.numericText())
                }
                .frame(minWidth: 96, alignment: .trailing)
            }
            Button { open() } label: {
                Image(systemName: "ellipsis").font(.system(size: 15, weight: .semibold)).foregroundStyle(Look.dim)
                    .frame(width: 32, height: 32).contentShape(Rectangle())
            }
            .accessibilityLabel("Settings")
        }
        .padding(.horizontal, 18).padding(.vertical, 10)
        .background(.ultraThinMaterial)
        .overlay(alignment: .bottom) { Rectangle().fill(Look.line).frame(height: 0.5) }
    }

    private func open() {
        sheetExpanded = false
        settings = true
    }

    private func status(_ now: Date) -> String {
        switch session.link {
        case .connecting: return "Connecting…"
        case .offline: return "Offline"
        case .live: return session.busy ? "Working… \(Int(now.timeIntervalSince(session.started)))s" : "Idle"
        }
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: 8) {
            TextField("", text: $draft, prompt: Text("Ask Eviq anything").foregroundStyle(Look.dim), axis: .vertical)
                .lineLimit(1...6).focused($typing).padding(.horizontal, 10).padding(.top, 4)
            HStack(spacing: 6) {
                Button { open() } label: {
                    HStack(spacing: 4) {
                        Text(session.model.isEmpty ? "Model" : session.model).lineLimit(1)
                        Image(systemName: "chevron.down").font(.system(size: 9, weight: .bold))
                    }
                    .font(.footnote.weight(.medium)).foregroundStyle(Look.dim)
                    .padding(.horizontal, 10).frame(height: 30)
                    .background(Color.white.opacity(0.07), in: Capsule())
                }
                if !session.mode.isEmpty {
                    Text(session.mode).font(.footnote).foregroundStyle(Look.faint).padding(.horizontal, 6)
                }
                Spacer(minLength: 8)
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
                        .frame(width: 32, height: 32).background(.white, in: Circle())
                        .contentTransition(.symbolEffect(.replace))
                }
                .disabled(!session.busy && empty)
                .opacity(!session.busy && empty ? 0.25 : 1)
                .animation(Look.spring, value: empty)
                .accessibilityLabel(session.busy ? "Stop" : "Send")
            }
        }
        .padding(10)
        .glass(26)
        .padding(.horizontal, 12).padding(.bottom, 6).padding(.top, 6)
        .sensoryFeedback(.impact(weight: .light), trigger: session.items.count)
    }
}

/// Model, mode and pairing, in one sheet that rises from the bottom.
private struct SettingsSheet: View {
    let session: Session
    let unpair: () -> Void
    /// The sheet rests at the height of its content and can still expand to full height.
    @Binding var height: CGFloat
    @Environment(\.dismiss) private var dismiss
    @State private var other = ""
    @State private var shown = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("Settings").font(.headline)
                    Spacer()
                    Button("Done") { dismiss() }.fontWeight(.semibold).foregroundStyle(.white)
                }
                .padding(.horizontal, 6).padding(.bottom, 10)

                label("Model")
                VStack(spacing: 0) {
                    ForEach(Array(session.recentModels.enumerated()), id: \.element) { i, m in
                        Button { choose(m) } label: {
                            HStack {
                                Text(m).lineLimit(1)
                                Spacer()
                                if m == session.model { Image(systemName: "checkmark").font(.footnote.weight(.semibold)) }
                            }
                            .padding(.horizontal, 16).frame(height: 48).contentShape(Rectangle())
                        }
                        .buttonStyle(RowPress())
                        .opacity(shown ? 1 : 0).offset(y: shown ? 0 : 10)
                        .animation(Look.spring.delay(Double(i) * 0.035), value: shown)
                        Divider().overlay(Look.line).padding(.leading, 16)
                    }
                    TextField("", text: $other, prompt: Text("Other model id").foregroundStyle(Look.dim))
                        .textInputAutocapitalization(.never).autocorrectionDisabled().submitLabel(.done)
                        .onSubmit { choose(other) }
                        .padding(.horizontal, 16).frame(height: 48)
                }
                .background(Self.fill, in: Self.group)

                label("This computer").padding(.top, 14)
                VStack(alignment: .leading, spacing: 0) {
                    HStack {
                        Text("Permission mode")
                        Spacer()
                        Text(session.mode.isEmpty ? "—" : session.mode).foregroundStyle(Look.dim)
                    }
                    .padding(.horizontal, 16).frame(height: 48)
                    Divider().overlay(Look.line).padding(.leading, 16)
                    Text(session.workspace).font(.footnote).foregroundStyle(Look.soft).lineLimit(2).truncationMode(.head)
                        .textSelection(.enabled)
                        .padding(.horizontal, 16).padding(.vertical, 13)
                }
                .background(Self.fill, in: Self.group)

                Button {
                    dismiss()
                    unpair()
                } label: {
                    Text("Unpair this iPhone").frame(maxWidth: .infinity).frame(height: 48)
                }
                .buttonStyle(RowPress())
                .background(Self.fill, in: Self.group)
                .padding(.top, 24)
                Text("To connect again, scan the code on your computer.")
                    .font(.footnote).foregroundStyle(Look.faint).frame(maxWidth: .infinity)
            }
            .padding(.horizontal, 20).padding(.top, 24).padding(.bottom, 24)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        }
        .background(Color.black.opacity(0.35))
        .scrollBounceBehavior(.basedOnSize)
        .onAppear { shown = true }
        .sensoryFeedback(.selection, trigger: session.model)
    }

    private static let fill = Color.white.opacity(0.07)
    private static let group = RoundedRectangle(cornerRadius: 20, style: .continuous)

    private func label(_ text: String) -> some View {
        Text(text).font(.footnote.weight(.medium)).foregroundStyle(Look.dim).padding(.leading, 6)
    }

    private func choose(_ name: String) {
        let m = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !m.isEmpty else { return }
        other = ""
        if m != session.model { Task { await session.setModel(m) } }
        dismiss()
    }
}

private struct RowPress: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(.white)
            .background(Color.white.opacity(configuration.isPressed ? 0.08 : 0), in: RoundedRectangle(cornerRadius: 20, style: .continuous))
            .animation(.easeOut(duration: 0.15), value: configuration.isPressed)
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
                if input.count > 2 { Details(text: input) }
                HStack(spacing: 8) {
                    Button("Allow once") { Task { await session.approve(id, "once") } }.buttonStyle(Solid(compact: true))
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
                .frame(minHeight: 32).padding(.trailing, 16).contentShape(Rectangle())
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
