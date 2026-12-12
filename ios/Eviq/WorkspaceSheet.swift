import SwiftUI

struct WorkspaceSheet: View {
    let remote: Remote
    let models: Bool
    @Environment(\.dismiss) private var dismiss
    @State private var route: [Page] = []
    @State private var size: PresentationDetent = .fraction(0.64)

    enum Page: String, Hashable {
        case model = "Model and permissions", session = "Session", checkpoints = "Checkpoints"
        case team = "Team", ensemble = "Ensemble", queue = "Queue", aside = "Side chat"
        case steps = "Tool output", timeline = "Timeline", changes = "Changes", files = "Project files"
        case skills = "Skills", mcp = "MCP servers", network = "Network", log = "Team activity"

        var icon: String {
            switch self {
            case .model: "slider.horizontal.3"
            case .session: "bubble.left.and.text.bubble.right"
            case .checkpoints: "clock.arrow.circlepath"
            case .team: "person.2"
            case .ensemble: "square.3.layers.3d"
            case .queue: "list.number"
            case .aside: "bubble.left.and.bubble.right"
            case .steps: "terminal"
            case .timeline: "clock"
            case .changes: "plus.forwardslash.minus"
            case .files: "folder"
            case .skills: "book"
            case .mcp: "puzzlepiece.extension"
            case .network: "network"
            case .log: "list.bullet"
            }
        }
    }

    var body: some View {
        NavigationStack(path: $route) {
            Group {
                if remote.workspace?.controls == nil {
                    ContentUnavailableView("Update Eviq on your computer", systemImage: "arrow.down.circle",
                        description: Text("Workspace tools require a newer desktop app."))
                } else if models {
                    page(.model)
                } else if let state = remote.workspace, let tools = state.controls {
                    menu(state, tools)
                }
            }
            .navigationTitle(models ? Page.model.rawValue : "Workspace")
            .navigationBarTitleDisplayMode(.inline)
            .navigationDestination(for: Page.self) { item in
                page(item).navigationTitle(item.rawValue)
            }
            .toolbar { Button("Done") { dismiss() } }
        }
        .environment(remote)
        .safeAreaInset(edge: .bottom) {
            if !remote.online || !remote.problem.isEmpty {
                Text(remote.online ? remote.problem : "Connection lost")
                    .font(.callout).padding().background(.regularMaterial, in: RoundedRectangle(cornerRadius: 20))
            }
        }
        .onChange(of: route) { _, value in if !value.isEmpty { size = .large } }
        .presentationDetents(models ? [.large] : [.fraction(0.64), .large], selection: $size)
        .presentationDragIndicator(.visible)
        .tint(.primary)
    }

    private func link(_ item: Page, _ detail: String = "") -> some View {
        NavigationLink(value: item) {
            HStack {
                Label(item.rawValue, systemImage: item.icon)
                Spacer()
                if !detail.isEmpty { Text(detail).foregroundStyle(.secondary).lineLimit(1) }
            }
        }
    }

    private func menu(_ state: Workspace, _ tools: Controls) -> some View {
        List {
            Section {
                link(.files)
                link(.model, state.mode.capitalized)
                link(.team)
                link(.queue, tools.queue.isEmpty ? "" : String(tools.queue.count))
                link(.aside).disabled(state.session.isEmpty)
            }
            Section {
                link(.session).disabled(state.session.isEmpty)
                link(.checkpoints).disabled(state.session.isEmpty || state.busy)
                link(.changes, tools.changes.isEmpty ? "" : String(tools.changes.count))
                link(.steps)
                link(.timeline)
            } header: {
                Text([state.project, tools.branch].filter { !$0.isEmpty }.joined(separator: " · "))
            }
            Section("Computer") {
                link(.ensemble, tools.ensemble ? "On" : "Off")
                link(.skills)
                link(.mcp)
                link(.network)
            }
            Section("iPhone") { AppearancePicker() }
        }
    }

    @ViewBuilder private func page(_ item: Page) -> some View {
        if let state = remote.workspace, let tools = state.controls {
            switch item {
            case .model: ModelSettings(state: state, tools: tools)
            case .ensemble: EnsembleSettings(state: state, tools: tools)
            case .session: SessionActions(state: state, tools: tools)
            case .checkpoints: Checkpoints(state: state, tools: tools)
            case .team: Team(state: state, tools: tools)
            case .aside: Aside(state: state, tools: tools)
            case .queue: queue(tools)
            case .files: ToolPage(kind: "files", query: "", done: { dismiss() })
            default: ToolPage(kind: "inspect", query: String(describing: item))
            }
        }
    }

    private func queue(_ tools: Controls) -> some View {
        List {
            ForEach(tools.queue.indices, id: \.self) { index in
                VStack(alignment: .leading, spacing: 12) {
                    Text(tools.queue[index])
                    HStack {
                        if index > 0 {
                            Button("Send first") { remote.act("first", text: String(index)) }
                        }
                        Spacer()
                        Button("Remove", role: .destructive) { remote.act("remove", text: String(index)) }
                    }.buttonStyle(.borderless).font(.subheadline)
                }.padding(.vertical, 6)
            }
        }
        .disabled(!remote.pending.isEmpty)
        .overlay {
            if tools.queue.isEmpty {
                ContentUnavailableView("Queue is empty", systemImage: Page.queue.icon,
                    description: Text("While Eviq works, type a message and choose Send later."))
            }
        }
    }
}

private struct ModelSettings: View {
    @Environment(Remote.self) private var remote
    let state: Workspace
    let tools: Controls
    @State private var permission: Controls.Option?

    var body: some View {
        List {
            Section("Saved connections") {
                ForEach(tools.profiles.indices, id: \.self) { index in
                    let item = tools.profiles[index]
                    Button {
                        if let value = item.value { remote.act("model", text: value) }
                    } label: {
                        HStack {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(item.title)
                                Text(item.detail ?? "").font(.footnote).foregroundStyle(.secondary)
                            }
                            Spacer()
                            if item.selected == true { Image(systemName: "checkmark") }
                        }
                    }
                }
                if let active = tools.profiles.first(where: { $0.selected == true })?.value {
                    NavigationLink("Browse provider models") {
                        ToolPage(kind: "catalogue", query: active).navigationTitle("Models")
                    }
                }
                if tools.profiles.isEmpty { Text("Connect a provider on your computer.").foregroundStyle(.secondary) }
            }
            Section {
                Picker("Thinking depth", selection: Binding(get: { tools.effort }, set: { remote.act("effort", text: $0) })) {
                    Text("Default").tag("")
                    ForEach(tools.efforts, id: \.value) { item in Text(item.label).tag(item.value) }
                }
            } footer: { Text(tools.efforts.first(where: { $0.value == tools.effort })?.hint ?? "") }
            Section("Permission mode") {
                ForEach(tools.modes, id: \.value) { mode in
                    Button {
                        if mode.value != state.mode { permission = mode }
                    } label: {
                        HStack {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(mode.label)
                                Text(mode.hint).font(.footnote).foregroundStyle(.secondary)
                            }
                            Spacer()
                            if mode.value == state.mode { Image(systemName: "checkmark") }
                        }
                    }
                }
            }
        }
        .disabled(state.busy || !remote.pending.isEmpty)
        .alert("Switch to \(permission?.label ?? "")?", isPresented: Binding(
            get: { permission != nil }, set: { if !$0 { permission = nil } }
        ), presenting: permission) { mode in
            Button("Switch mode") { remote.act("mode", text: mode.value) }
            Button("Cancel", role: .cancel) {}
        } message: { mode in Text(mode.hint) }
    }
}

private struct EnsembleSettings: View {
    @Environment(Remote.self) private var remote
    let state: Workspace
    let tools: Controls
    var body: some View {
        List {
            Section {
                Toggle("Use Ensemble", isOn: Binding(get: { tools.ensemble }, set: {
                    remote.act("ensemble", text: $0 ? "on" : "off")
                }))
                Button("Scan for agents") { remote.act("scan") }
            } footer: {
                Text("Eviq can delegate work to agents installed on your computer and review their changes.")
            }
            ForEach(tools.agents) { agent in
                Section {
                    Toggle(agent.name, isOn: Binding(get: { agent.enabled }, set: {
                        remote.act("agent", text: agent.id + ($0 ? "\non" : "\noff"))
                    }))
                    Picker("Model", selection: Binding(get: { agent.model }, set: {
                        remote.act("agent", text: agent.id + "\nmodel\n" + $0)
                    })) {
                        Text("Default").tag("")
                        ForEach(agent.models, id: \.self) { Text($0).tag($0) }
                    }.disabled(!agent.enabled)
                }.disabled(!tools.ensemble)
            }
        }
        .disabled(state.busy || !remote.pending.isEmpty)
        .overlay { if !remote.pending.isEmpty { ProgressView() } }
    }
}

struct ToolPage: View {
    @Environment(Remote.self) private var remote
    @Environment(\.dismiss) private var dismiss
    let kind, query: String
    var done: (() -> Void)?
    @State private var items: [ToolRow]?
    @State private var loading: String?
    @State private var search = ""
    @State private var folder = ""
    @State private var switching: String?

    private func fetch() {
        guard remote.pending.isEmpty else { return }
        loading = remote.act(kind, text: kind == "files" ? folder : query)
    }

    var body: some View {
        List {
            if !folder.isEmpty {
                Button {
                    folder = folder.split(separator: "/").dropLast().joined(separator: "/")
                    fetch()
                } label: { Label(folder, systemImage: "arrow.up.left") }
            }
            if let items {
                ForEach(items.indices, id: \.self) { index in
                    let row = items[index]
                    if search.isEmpty || row.title.localizedCaseInsensitiveContains(search) {
                        entry(row)
                    }
                }
            }
        }
        .disabled(!remote.pending.isEmpty)
        .overlay {
            if loading != nil || switching != nil { ProgressView() }
            else if items?.isEmpty == true && folder.isEmpty {
                ContentUnavailableView(kind == "catalogue" ? "No listed models" : "No items yet", systemImage: "tray")
            }
        }
        .searchable(text: $search)
        .toolbar {
            Button("Refresh", systemImage: "arrow.clockwise") { fetch() }.disabled(!remote.pending.isEmpty)
        }
        .onAppear { if items == nil { fetch() } }
        .onChange(of: remote.pending) { _, pending in
            guard pending.isEmpty, let ack = remote.workspace?.ack else { return }
            if ack.id == loading, let rows = ack.rows {
                items = kind == "files" ? rows.sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending } : rows
            }
            if ack.id == switching && ack.error.isEmpty { dismiss() }
            loading = nil
            switching = nil
        }
    }

    @ViewBuilder private func entry(_ row: ToolRow) -> some View {
        if kind == "files", let path = row.value {
            let isFolder = row.detail == "Folder"
            Button {
                if isFolder {
                    folder = path
                    search = ""
                    fetch()
                } else {
                    remote.draft += (remote.draft.isEmpty ? "" : " ") + "@" + path + " "
                    done?()
                }
            } label: { Label(row.title, systemImage: isFolder ? "folder" : "doc") }
        } else if kind == "catalogue", let id = row.value {
            Button { switching = remote.act("model", text: query + "\n" + id) } label: { title(row) }
        } else if let body = row.body, !body.isEmpty {
            DisclosureGroup {
                if query == "changes" {
                    ScrollView(.horizontal) {
                        let lines = body.components(separatedBy: "\n")
                        LazyVStack(alignment: .leading, spacing: 3) {
                            ForEach(lines.indices, id: \.self) { i in
                                let line = lines[i]
                                Text(verbatim: line).foregroundStyle(line.hasPrefix("+") ? Color.green : line.hasPrefix("-") ? Color.red : Color.secondary)
                            }
                        }.font(.footnote.monospaced()).textSelection(.enabled)
                    }
                } else {
                    Text(verbatim: body).font(query == "steps" ? .footnote.monospaced() : .callout)
                        .textSelection(.enabled).padding(.vertical, 6)
                }
            } label: { title(row) }
        } else { title(row) }
    }

    private func title(_ row: ToolRow) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(row.title).lineLimit(3)
            if let detail = row.detail { Text(detail).font(.footnote).foregroundStyle(.secondary) }
        }.padding(.vertical, 3)
    }
}
