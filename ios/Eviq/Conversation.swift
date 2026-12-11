import SwiftUI

struct Conversation: View {
    @Bindable var remote: Remote
    @State private var panel = false
    @State private var showSteps = false
    @State private var pinned = true
    @State private var nearEnd = true
    @State private var position = ScrollPosition(edge: .bottom)
    @FocusState private var typing: Bool
    @Environment(\.accessibilityReduceMotion) private var reduce

    private var state: Workspace? { remote.workspace }
    private var ready: Bool { remote.online && remote.pending.isEmpty }
    private var text: String { remote.draft.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(spacing: 0) {
            title
            if !remote.online {
                offline
            } else if let state {
                transcript(state)
                if !remote.problem.isEmpty || !state.issue.isEmpty {
                    Text(remote.problem.isEmpty ? state.issue : remote.problem)
                        .foregroundStyle(.secondary).font(.callout)
                        .padding(.horizontal).padding(.vertical, 8)
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if remote.online, let state { composer(state) }
        }
        .background(Color(uiColor: .systemBackground))
        .buttonStyle(Press())
        .sensoryFeedback(.selection, trigger: panel)
        .sheet(isPresented: $panel) { Sessions(remote: remote) }
        .onOpenURL { url in
            guard url == RunAttributes.url else { return }
            panel = false
            typing = false
            end()
        }
        .onChange(of: state?.approval != nil) { _, active in
            if active { panel = false; typing = false; end() }
        }
        .onChange(of: state?.session) { _, _ in
            panel = false
            showSteps = false
            end()
        }
    }

    private var title: some View {
        HStack {
            Button { typing = false; panel = true } label: {
                Image(systemName: "line.3.horizontal.decrease").font(.title3.weight(.medium))
                    .frame(width: 46, height: 46).crystal(Circle())
            }.accessibilityLabel("Sessions and connection")
            Spacer()
            VStack(spacing: 2) {
                Text(state?.session == "" ? "New session" : state?.title ?? "Eviq").font(.headline).lineLimit(1)
                HStack(spacing: 4) {
                    Image(systemName: remote.online ? "lock.fill" : "wifi.slash").font(.caption2)
                    Text(state?.project ?? remote.pair?.host ?? "").lineLimit(1)
                }.font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            Button {
                remote.act("new")
                typing = true
            } label: {
                Image(systemName: "square.and.pencil").font(.title3.weight(.medium))
                    .frame(width: 46, height: 46).crystal(Circle())
            }.accessibilityLabel("New session")
                .disabled(!ready || state?.busy == true || !text.isEmpty)
        }.padding(.horizontal, 17).padding(.vertical, 8)
    }

    private var offline: some View {
        VStack(spacing: 22) {
            Spacer()
            Image(systemName: "laptopcomputer.and.iphone").font(.system(size: 54, weight: .light))
                .symbolEffect(.pulse, isActive: remote.waiting)
            Text(remote.waiting ? "Connecting…" : "Connection lost").font(.title2.weight(.medium))
            Text(remote.problem).foregroundStyle(.secondary).multilineTextAlignment(.center)
            Spacer()
            if !remote.waiting, let credentials = remote.pair {
                Button { remote.connect(credentials) } label: { Text("Reconnect").actionPill() }
            }
            Button("Pair another computer") { remote.forget() }.frame(height: 44)
        }.padding(28)
    }

    private func end() {
        pinned = true
        position.scrollTo(edge: .bottom)
    }

    @ViewBuilder private func transcript(_ state: Workspace) -> some View {
        if state.chat.isEmpty && state.reply.isEmpty && remote.outgoing.isEmpty && !state.busy && state.approval == nil {
            VStack(spacing: 20) {
                Spacer()
                Chrome().frame(width: 86)
                Text("What’s next?").font(.system(size: 32, weight: .medium)).tracking(-1.2)
                Spacer()
            }.frame(maxWidth: .infinity, minHeight: 0, maxHeight: .infinity)
                .clipped().contentShape(Rectangle()).onTapGesture { typing = false }
        } else {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 20) {
                    ForEach(Array(state.chat.enumerated()), id: \.offset) { _, entry in
                        if entry.role == "user" {
                            bubble(entry.text)
                        } else {
                            Response(text: entry.text)
                        }
                    }
                    if !remote.outgoing.isEmpty && state.chat.last != Workspace.Chat(role: "user", text: remote.outgoing) {
                        bubble(remote.outgoing)
                    }
                    if state.busy || !state.steps.isEmpty {
                        work(state)
                    }
                    if !state.reply.isEmpty {
                        Response(text: state.reply)
                    }
                    if let card = state.approval {
                        Decision(card: card, decide: { remote.act($0) })
                            .disabled(!ready)
                            .transition(.move(edge: .bottom).combined(with: .opacity))
                    }
                    if !state.busy, let last = state.chat.last, last.role == "assistant" {
                        CopyAnswer(text: last.text)
                    }
                }
                .padding(.horizontal, 20).padding(.vertical, 18)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .scrollPosition($position).defaultScrollAnchor(.bottom, for: .initialOffset)
            .scrollDismissesKeyboard(.interactively)
            .onScrollGeometryChange(for: Bool.self) { info in
                info.contentSize.height - info.visibleRect.maxY < 65
            } action: { _, close in nearEnd = close }
            .onScrollPhaseChange { _, phase in
                if phase == .interacting { pinned = false }
                if phase == .idle { pinned = nearEnd }
            }
            .onScrollGeometryChange(for: CGFloat.self) { $0.contentSize.height - $0.containerSize.height }
                action: { _, _ in if pinned { position.scrollTo(edge: .bottom) } }
            .overlay(alignment: .bottom) {
                if !pinned && !nearEnd {
                    Button { withAnimation(.settle) { end() } } label: {
                        Image(systemName: "arrow.down").frame(width: 44, height: 44).crystal(Circle())
                    }.padding(.bottom, 8).accessibilityLabel("Latest message")
                }
            }
        }
    }

    private func bubble(_ text: String) -> some View {
        HStack {
            Spacer(minLength: 34)
            Text(text).lineSpacing(3).textSelection(.enabled)
                .padding(.horizontal, 17).padding(.vertical, 12)
                .background(Color.primary.opacity(0.067), in: RoundedRectangle(cornerRadius: 23))
        }.transition(reduce ? .opacity : .asymmetric(
            insertion: .offset(y: 54).combined(with: .opacity).combined(with: .scale(scale: 0.91, anchor: .bottomTrailing)),
            removal: .identity))
    }

    private func work(_ state: Workspace) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Button { withAnimation(.settle) { showSteps.toggle() } } label: {
                HStack(spacing: 10) {
                    if state.busy && state.approval == nil { Pulse() }
                    else { Image(systemName: state.approval != nil ? "hand.raised" : "list.bullet") }
                    Text(state.approval != nil ? "Review needed" : state.busy ? "Working" : "Activity")
                        .font(.subheadline.weight(.medium)).contentTransition(.interpolate)
                    if !state.steps.isEmpty {
                        Image(systemName: "chevron.right").font(.caption2.weight(.semibold)).rotationEffect(.degrees(showSteps ? 90 : 0))
                    }
                }
                .frame(minHeight: 40).contentShape(Rectangle())
            }.disabled(state.steps.isEmpty)
            if showSteps {
                ForEach(Array(state.steps.enumerated()), id: \.offset) { _, step in
                    Label(step.title, systemImage: step.error ? "exclamationmark.circle" : step.done ? "checkmark" : "clock")
                        .font(.footnote.monospaced()).foregroundStyle(.secondary)
                }
            } else if let step = state.steps.last, !step.done {
                Text(step.title).font(.footnote.monospaced()).lineLimit(2).foregroundStyle(.secondary)
            }
        }.transition(.blurReplace)
    }

    private func submit(_ state: Workspace) {
        typing = false
        withAnimation(reduce ? .linear(duration: 0.12) : .spring(duration: 0.44, bounce: 0.15)) {
            end()
            remote.act(state.busy ? "steer" : "send", text: text)
        }
        UIImpactFeedbackGenerator(style: .soft).impactOccurred()
    }

    private func composer(_ state: Workspace) -> some View {
        VStack(alignment: .leading, spacing: 9) {
            TextField(state.busy ? "Guide Eviq…" : "Message Eviq", text: $remote.draft, axis: .vertical)
                .lineLimit(1...6).focused($typing).padding(.horizontal, 11).padding(.top, 10)
                .disabled(state.approval != nil)
            HStack(spacing: 9) {
                Button { typing = false; panel = true } label: {
                    Image(systemName: "plus").font(.system(size: 19, weight: .medium))
                        .frame(width: 40, height: 40).background(.primary.opacity(0.055), in: Circle())
                }.accessibilityLabel("Session menu")
                Text(state.model).font(.subheadline.weight(.medium)).foregroundStyle(.secondary).lineLimit(1)
                Spacer(minLength: 0)
                if typing {
                    Button { typing = false } label: {
                        Image(systemName: "keyboard.chevron.compact.down").frame(width: 38, height: 40)
                    }.accessibilityLabel("Hide keyboard")
                }
                if state.busy {
                    Button { remote.act("stop") } label: {
                        Image(systemName: "stop.fill").font(.subheadline).frame(width: 40, height: 40)
                            .background(.primary.opacity(0.09), in: Circle())
                    }.disabled(!ready).accessibilityLabel("Stop task").transition(.scale.combined(with: .opacity))
                }
                if !state.busy || !text.isEmpty {
                    let canSend = ready && !text.isEmpty && state.approval == nil
                    Button { submit(state) } label: {
                        Image(systemName: "arrow.up").font(.system(size: 20, weight: .semibold))
                            .foregroundStyle(Color(uiColor: .systemBackground)).frame(width: 40, height: 40)
                            .background(Color.primary.opacity(canSend ? 1 : 0.20), in: Circle())
                            .symbolEffect(.bounce, value: remote.outgoing)
                    }.disabled(!canSend).accessibilityLabel("Send")
                        .transition(.scale.combined(with: .opacity))
                }
            }
        }
        .padding(11).crystal(RoundedRectangle(cornerRadius: 32))
        .shadow(color: .black.opacity(0.06), radius: 12, y: 5)
        .animation(.settle, value: text.isEmpty)
        .animation(.settle, value: state.busy)
        .padding(.horizontal, 14).padding(.vertical, 8)
    }
}

private struct Pulse: View {
    @Environment(\.accessibilityReduceMotion) private var reduce
    var body: some View {
        TimelineView(.animation(paused: reduce)) { time in
            Canvas { context, size in
                let clock = time.date.timeIntervalSinceReferenceDate
                context.translateBy(x: size.width / 2, y: size.height / 2)
                context.rotate(by: .radians(clock * 1.2))
                for i in 0..<12 {
                    let phase = sin(clock * 4 + Double(i) * .pi / 6)
                    let length = 6 + 2 * phase
                    let rect = CGRect(x: -1.15, y: 4, width: 2.3, height: length)
                    context.fill(Path(roundedRect: rect, cornerRadius: 1.15), with: .color(.primary.opacity(0.66 + 0.33 * phase)))
                    context.rotate(by: .degrees(30))
                }
            }
        }.frame(width: 26, height: 26).accessibilityHidden(true)
    }
}

private struct Response: View {
    let text: String
    var body: some View {
        let parts = text.components(separatedBy: "\u{60}\u{60}\u{60}")
        VStack(alignment: .leading, spacing: 10) {
            ForEach(parts.indices, id: \.self) { i in
                let content = parts[i].trimmingCharacters(in: .newlines)
                if i.isMultiple(of: 2) {
                    Text((try? AttributedString(markdown: content, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(content))
                        .lineSpacing(4)
                } else {
                    ScrollView(.horizontal) {
                        Text(content).font(.footnote.monospaced()).padding(14)
                    }.background(.primary.opacity(0.055), in: RoundedRectangle(cornerRadius: 16))
                }
            }
        }.textSelection(.enabled)
    }
}

private struct CopyAnswer: View {
    let text: String
    @State private var copied = false
    var body: some View {
        Button {
            UIPasteboard.general.string = text
            copied = true
        } label: {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                .contentTransition(.symbolEffect(.replace)).frame(width: 44, height: 44)
        }.foregroundStyle(.secondary).accessibilityLabel("Copy reply")
        .task(id: copied) {
            if copied { try? await Task.sleep(for: .seconds(1.6)); copied = false }
        }
    }
}

private struct Decision: View {
    let card: Workspace.Approval
    let decide: (String) -> Void
    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Label("\(card.risk) risk", systemImage: "hand.raised").font(.subheadline.weight(.semibold))
            Text(card.title).font(.title3.weight(.semibold))
            if !card.command.isEmpty { Text(card.command).font(.callout.monospaced()).textSelection(.enabled) }
            let details = [card.description, card.reason ?? "", card.risk_detail, card.network]
            ForEach(details.indices, id: \.self) { index in
                let field = details[index]
                if !field.isEmpty { Text(field).font(.callout) }
            }
            ForEach(card.files, id: \.full_path) { file in Text(file.full_path).font(.footnote.monospaced()) }
            if let preview = card.preview {
                Text(preview.joined(separator: "\n")).font(.footnote.monospaced())
            }
            HStack {
                Button("Deny") { decide("deny") }.frame(maxWidth: .infinity)
                Button { decide("once") } label: { Text("Allow once").actionPill() }
            }
        }.padding(18).background(.primary.opacity(0.055), in: RoundedRectangle(cornerRadius: 24))
    }
}

private struct Sessions: View {
    let remote: Remote
    @Environment(\.dismiss) private var dismiss
    @State private var search = ""
    @State private var confirming = false
    private var canSwitch: Bool {
        remote.online && remote.pending.isEmpty && remote.workspace?.busy == false && remote.draft.isEmpty
    }

    var body: some View {
        NavigationStack {
            List {
                if let state = remote.workspace {
                    Section {
                        Button {
                            remote.act("new")
                            dismiss()
                        } label: { Label("New session", systemImage: "square.and.pencil") }
                            .disabled(!canSwitch)
                        ForEach(state.sessions.filter { search.isEmpty || $0.title.localizedCaseInsensitiveContains(search) }) { item in
                            Button {
                                remote.act("open", text: item.id)
                                dismiss()
                            } label: {
                                HStack {
                                    Text(item.title).lineLimit(2)
                                    Spacer()
                                    if item.id == state.session { Image(systemName: "checkmark") }
                                }
                            }.disabled(!canSwitch || item.id == state.session)
                        }
                    } header: { Text(state.project) } footer: {
                        if !canSwitch { Text("Switch sessions after the task finishes and your draft is clear.") }
                    }
                    Section("Desktop") {
                        LabeledContent("Model", value: state.model)
                        LabeledContent("Mode", value: state.mode.capitalized)
                        LabeledContent("Private address", value: remote.pair?.host ?? "")
                    }
                }
                Button(role: .destructive) {
                    if confirming { dismiss(); remote.forget() }
                    else { withAnimation(.settle) { confirming = true } }
                } label: { Text(confirming ? "Tap to forget this computer" : "Forget computer") }
            }
            .navigationTitle("Sessions").navigationBarTitleDisplayMode(.inline)
            .searchable(text: $search, prompt: "Search sessions")
            .toolbar { Button("Done") { dismiss() } }
        }
        .presentationDetents([.fraction(0.56), .large])
        .presentationDragIndicator(.visible)
        .tint(.primary)
    }
}
