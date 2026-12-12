import SwiftUI

struct Conversation: View {
    @Bindable var remote: Remote
    enum Panel: String, Identifiable {
        case sessions, connection, tools, models
        var id: String { rawValue }
    }
    @State private var panel: Panel?
    @State private var speaker = Speaker()
    @State private var voice: Voice?
    @Environment(\.scenePhase) private var scene
    @AppStorage("appearance") private var appearance = Appearance.system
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
            if let voice {
                VoicePanel(voice: voice, close: closeVoice) { input in
                    remote.draft += (remote.draft.isEmpty ? "" : "\n") + input
                    closeVoice()
                    typing = true
                }
                .task { await voice.start(context: state?.chat.last?.text ?? "") }
                .transition(reduce ? .opacity : .move(edge: .bottom).combined(with: .opacity))
            } else if remote.online, let state { composer(state) }
        }
        .background(Color(uiColor: .systemBackground))
        .buttonStyle(Press())
        .sensoryFeedback(.selection, trigger: panel)
        .sheet(item: $panel) { page in
            Group {
                switch page {
                case .sessions: Sessions(remote: remote)
                case .connection: ConnectionDetails(remote: remote)
                case .tools, .models: WorkspaceSheet(remote: remote, models: page == .models)
                }
            }.preferredColorScheme(appearance.scheme)
        }
        .onOpenURL { url in
            guard url == RunAttributes.url else { return }
            panel = nil
            typing = false
            end()
        }
        .onChange(of: state?.approval != nil) { _, active in
            if active { closeVoice(); panel = nil; typing = false; end() }
        }
        .onChange(of: state?.session) { _, _ in
            speaker.stop()
            closeVoice()
            panel = nil
            showSteps = false
            end()
        }
        .onChange(of: scene) { if scene == .background { closeVoice(); speaker.stop() } }
        .onChange(of: remote.online) { if !remote.online { closeVoice(); speaker.stop() } }
        .onDisappear { speaker.stop(); closeVoice() }
    }

    private func closeVoice() {
        voice?.end()
        withAnimation(reduce ? nil : .settle) { voice = nil }
    }

    private var title: some View {
        HStack {
            Button { typing = false; panel = .sessions } label: {
                Image(systemName: "line.3.horizontal.decrease").font(.title3.weight(.medium))
                    .frame(width: 46, height: 46).crystal(Circle())
            }.accessibilityLabel("Sessions and connection")
            Spacer()
            Button { typing = false; panel = .connection } label: {
              VStack(spacing: 2) {
                Text(state?.session == "" ? "New session" : state?.title ?? "Eviq").font(.headline).lineLimit(1)
                HStack(spacing: 4) {
                    Image(systemName: remote.online ? "lock.fill" : "wifi.slash").font(.caption2)
                    Text(state?.project ?? remote.pair?.host ?? "").lineLimit(1)
                }.font(.caption).foregroundStyle(.secondary)
              }.frame(minHeight: 44).contentShape(Rectangle())
            }.accessibilityHint("Show connection and appearance")
            Spacer()
            HStack(spacing: 0) {
                Button {
                    speaker.stop()
                    typing = false
                    withAnimation(reduce ? nil : .settle) { voice = Voice() }
                } label: {
                    Image(systemName: "waveform").frame(width: 44, height: 46)
                }.accessibilityLabel("Voice mode")
                    .disabled(!remote.online || state?.approval != nil)
                Button {
                    remote.act("new")
                    typing = true
                } label: {
                    Image(systemName: "square.and.pencil").frame(width: 44, height: 46)
                }.accessibilityLabel("New session")
                    .disabled(!ready || state?.busy == true || !text.isEmpty)
            }.font(.title3.weight(.medium)).padding(.horizontal, 3).crystal(Capsule())
        }.padding(.horizontal, 17).padding(.vertical, 8).disabled(voice != nil)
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
                EviqMark().frame(width: 86).background(Color(red: 0.106, green: 0.098, blue: 0.09),
                                                      in: RoundedRectangle(cornerRadius: 20))
                Text("What’s next?").font(.system(size: 32, weight: .medium)).tracking(-1.2)
                Spacer()
            }.frame(maxWidth: .infinity, minHeight: 0, maxHeight: .infinity)
                .clipped().contentShape(Rectangle()).onTapGesture { typing = false }
        } else {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 20) {
                    ForEach(Array(state.chat.enumerated()), id: \.offset) { index, entry in
                        if entry.role == "user" {
                            bubble(entry.text)
                        } else {
                            VStack(alignment: .leading, spacing: 4) {
                                Response(text: entry.text).equatable()
                                replyActions(state, at: index)
                            }
                        }
                    }
                    if !remote.outgoing.isEmpty && state.chat.last != Workspace.Chat(role: "user", text: remote.outgoing) {
                        bubble(remote.outgoing)
                    }
                    if state.busy || !state.steps.isEmpty {
                        work(state)
                    }
                    if let tools = state.controls, tools.planned && state.mode == "plan" {
                        Button { remote.act("carry") } label: {
                            Label("Carry out plan", systemImage: "play.fill")
                                .font(.subheadline.weight(.medium)).padding(12).crystal(Capsule())
                        }.disabled(!ready || state.busy)
                    }
                    if !state.reply.isEmpty {
                        Response(text: state.reply, streaming: true).equatable()
                    }
                    if let card = state.approval {
                        Decision(card: card, canRemember: state.controls != nil, decide: { remote.act($0) })
                            .disabled(!ready)
                            .transition(.move(edge: .bottom).combined(with: .opacity))
                    }
                }
                .padding(.horizontal, 20).padding(.vertical, 18)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .scrollPosition($position).defaultScrollAnchor(.bottom, for: .initialOffset)
            .disabled(voice != nil)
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

    private func replyActions(_ state: Workspace, at index: Int) -> some View {
        let answer = state.chat[index].text
        let prompt = state.chat.prefix(index).last { $0.role == "user" }?.text
        let speaking = speaker.owner == index
        let latest = index == state.chat.count - 1
        return HStack(spacing: 0) {
            CopyAnswer(text: answer)
            Button {
                speaker.stop()
                if !speaking {
                    let plain = ReplyBlock.parse(answer).map { String($0.content.characters) }.joined(separator: "\n")
                    speaker.speak(plain, owner: index)
                }
            } label: {
                actionIcon(speaking ? "stop.fill" : "speaker.wave.2")
                    .contentTransition(.symbolEffect(.replace))
            }.accessibilityLabel(speaking ? "Stop reading" : "Read aloud")
            ShareLink(item: answer) { actionIcon("square.and.arrow.up") }
                .accessibilityLabel("Share reply")
            Menu {
                Section(state.project) {
                    if state.controls != nil {
                        Button(latest ? "Branch in new chat" : "Fork session", systemImage: "arrow.triangle.branch") {
                            remote.act("sessionCommand", text: "fork")
                        }.disabled(!ready || state.busy || state.session.isEmpty || !text.isEmpty)
                    }
                    Button("Quote in draft", systemImage: "text.quote") {
                        remote.draft += (remote.draft.isEmpty ? "" : "\n\n") + "> " + answer.replacingOccurrences(of: "\n", with: "\n> ") + "\n\n"
                        typing = true
                    }
                }
                Section("Current model · " + state.model) {
                    if let prompt {
                        Button("Retry", systemImage: "arrow.triangle.2.circlepath") {
                            remote.act("send", text: prompt)
                        }.disabled(!ready || state.busy || !text.isEmpty)
                    }
                    if state.controls != nil {
                        Button("Model settings", systemImage: "slider.horizontal.3") { panel = .models }
                    }
                }
            } label: { actionIcon("ellipsis") }
            .accessibilityLabel("More reply actions")
        }
        .padding(.leading, -8)
        .tint(.primary)
    }

    private func actionIcon(_ name: String) -> some View {
        Image(systemName: name).font(.system(size: 15, weight: .medium))
            .foregroundStyle(Color.primary.opacity(0.72))
            .frame(width: 32, height: 44).contentShape(Rectangle())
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
            _ = remote.act(state.busy ? "steer" : "send", text: text)
        }
        UIImpactFeedbackGenerator(style: .soft).impactOccurred()
    }

    private func composer(_ state: Workspace) -> some View {
        VStack(alignment: .leading, spacing: 9) {
            if let tools = state.controls, !tools.queue.isEmpty || (state.busy && !text.isEmpty) {
                HStack {
                    Button { typing = false; panel = .tools } label: {
                        Label("\(tools.queue.count) queued", systemImage: "text.line.first.and.arrowtriangle.forward")
                    }
                    Spacer()
                    if state.busy && !text.isEmpty {
                        Button("Send later") { remote.act("later", text: text) }
                            .disabled(!ready || state.approval != nil)
                    }
                }.font(.subheadline.weight(.medium)).padding(.horizontal, 11).padding(.top, 5)
            }
            TextField(state.busy ? "Guide Eviq…" : "Message Eviq", text: $remote.draft, axis: .vertical)
                .lineLimit(1...6).focused($typing).padding(.horizontal, 11).padding(.top, 10)
                .disabled(state.approval != nil)
            HStack(spacing: 9) {
                Button { typing = false; panel = .tools } label: {
                    Image(systemName: "plus").font(.system(size: 19, weight: .medium))
                        .frame(width: 40, height: 40).background(.primary.opacity(0.055), in: Circle())
                }.accessibilityLabel("Workspace tools")
                Button { typing = false; panel = .models } label: {
                    HStack(spacing: 5) {
                        Text(state.model).lineLimit(1)
                        Image(systemName: "chevron.down").font(.caption2.weight(.semibold))
                    }.font(.subheadline.weight(.medium)).foregroundStyle(.secondary).frame(minHeight: 40)
                }.accessibilityLabel("Model and permissions")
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


private struct Decision: View {
    let card: Workspace.Approval
    let canRemember: Bool
    let decide: (String) -> Void
    @State private var confirm = false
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
            if canRemember && card.remember == true {
                Button("Always allow for this session") { confirm = true }
                    .font(.subheadline).frame(maxWidth: .infinity, minHeight: 44)
                    .confirmationDialog("Allow matching actions for this session?", isPresented: $confirm, titleVisibility: .visible) {
                        Button("Allow for session") { decide("session") }
                    }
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
                        AppearancePicker()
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

private struct ConnectionDetails: View {
    let remote: Remote
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Label(remote.online ? "Encrypted connection" : "Offline",
                          systemImage: remote.online ? "lock.fill" : "wifi.slash")
                        .font(.headline)
                    LabeledContent("Project", value: remote.workspace?.project ?? "—")
                    LabeledContent("Address", value: remote.pair?.host ?? "—")
                    if remote.online { LabeledContent("Encryption", value: "TLS 1.3") }
                } footer: {
                    Text("The lock shows that messages and actions are encrypted between this iPhone and your paired computer.")
                }
                Section("Appearance") { AppearancePicker().pickerStyle(.segmented) }
            }
            .navigationTitle("Connection").navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
        }
        .presentationDetents([.fraction(0.61), .large])
        .presentationDragIndicator(.visible)
    }
}
