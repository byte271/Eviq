import SwiftUI

struct SessionActions: View {
    @Environment(Remote.self) private var remote
    let state: Workspace
    let tools: Controls
    @State private var name = ""
    @State private var undo = false

    private func action(_ command: String) {
        remote.act("sessionCommand", text: command)
    }

    var body: some View {
        List {
            Section("Session title") {
                TextField("Session title", text: $name)
                Button("Rename") { action("name " + name) }
                    .disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || name.count > 160)
            }
            Section {
                Button("Fork session") { action("fork") }
                Button("Open sub-session") { action("sub") }
                NavigationLink(value: WorkspaceSheet.Page.checkpoints) { Text("Checkpoints") }
                Button("Undo last prompt", role: .destructive) { undo = true }
            }.disabled(!remote.draft.isEmpty)
            Section {
                if tools.limit > 0 {
                    ProgressView(value: Double(min(tools.context, tools.limit)), total: Double(tools.limit)) {
                        Text("Context")
                    } currentValueLabel: { Text("\(tools.context) of \(tools.limit) tokens") }
                }
                Button("Token usage") { action("usage") }
                Button("Export Markdown to project") { action("export") }
                if !tools.notice.isEmpty { Text(tools.notice).font(.callout).textSelection(.enabled) }
            }
        }
        .disabled(state.busy || !remote.pending.isEmpty)
        .onAppear { name = state.title }
        .confirmationDialog("Restore files and conversation to before your last prompt?", isPresented: $undo, titleVisibility: .visible) {
            Button("Undo last prompt", role: .destructive) { action("undo") }
        }
    }
}

struct Checkpoints: View {
    @Environment(Remote.self) private var remote
    let state: Workspace
    let tools: Controls
    @State private var selected: Int?
    @State private var requested = false

    var body: some View {
        List {
            if state.busy || !remote.pending.isEmpty {
                ProgressView()
            } else if !remote.draft.isEmpty {
                Text("Clear your draft before restoring or forking a session.")
            } else if let items = tools.checkpoints, !items.isEmpty {
                ForEach(items, id: \.n) { point in
                    Button { selected = point.n } label: {
                        VStack(alignment: .leading, spacing: 6) {
                            Text(point.label).lineLimit(3)
                            Text(Date(timeIntervalSince1970: point.time), format: .dateTime.month().day().hour().minute())
                                .font(.footnote).foregroundStyle(.secondary)
                        }
                    }
                }
            } else {
                Text(tools.notice.isEmpty ? "No checkpoints yet" : tools.notice)
            }
        }
        .onAppear {
            guard !requested, !state.busy, remote.draft.isEmpty else { return }
            requested = remote.act("sessionCommand", text: "checkpoints") != nil
        }
        .confirmationDialog("Checkpoint #\(selected ?? 0)", isPresented: Binding(
            get: { selected != nil }, set: { if !$0 { selected = nil } }
        ), titleVisibility: .visible, presenting: selected) { point in
            Button("Fork from here") { remote.act("sessionCommand", text: "fork \(point)") }
            Button("Restore files only", role: .destructive) { remote.act("sessionCommand", text: "rewind \(point) code") }
            Button("Restore files and conversation", role: .destructive) { remote.act("sessionCommand", text: "rewind \(point)") }
        }
    }
}

struct Team: View {
    @Environment(Remote.self) private var remote
    let state: Workspace
    let tools: Controls
    @State private var role = "fix"
    @State private var task = ""
    @State private var recipient: Controls.Member?
    @State private var note = ""

    var body: some View {
        List {
            if !tools.members.isEmpty {
                Section("Members") {
                    ForEach(tools.members) { member in
                        Button { recipient = member; note = "" } label: {
                            VStack(alignment: .leading) {
                                Text(member.member.capitalized + " · " + member.state.capitalized)
                                Text(member.detail).foregroundStyle(.secondary).font(.footnote)
                            }
                        }.disabled(!state.busy || member.state != "working")
                    }
                    NavigationLink(value: WorkspaceSheet.Page.log) { Text("Team activity") }
                }
            }
            Section {
                Picker("Team", selection: $role) {
                    ForEach(["fix", "docs", "implement", "test"], id: \.self) { Text($0.capitalized).tag($0) }
                }.pickerStyle(.segmented)
                TextField("What should the team do?", text: $task, axis: .vertical).lineLimit(3...8)
                Button("Start team") {
                    remote.act("team", text: role + " " + task.trimmingCharacters(in: .whitespacesAndNewlines))
                }.disabled(task.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            } footer: {
                Text(state.mode == "plan" ? "Leave Plan mode to start a team." :
                    "Agents work in a private copy and merge reviewed changes. A team can use several times the tokens of a single task.")
            }.disabled(state.busy || state.mode == "plan" || !remote.pending.isEmpty)
        }
        .onAppear { if task.isEmpty { task = remote.draft } }
        .alert("Guide \(recipient?.member ?? "agent")", isPresented: Binding(
            get: { recipient != nil }, set: { if !$0 { recipient = nil } }
        ), presenting: recipient) { member in
            TextField("Message", text: $note)
            Button("Send") { remote.act("member:\(member.id)", text: note) }.disabled(note.isEmpty)
            Button("Cancel", role: .cancel) {}
        }
    }
}

struct Aside: View {
    @Environment(Remote.self) private var remote
    let state: Workspace
    let tools: Controls
    @State private var question = ""

    var body: some View {
        List {
            Section {
                TextField("Ask about this conversation", text: $question, axis: .vertical).lineLimit(2...6)
                Button("Ask on the side") { remote.act("aside", text: question) }
                    .disabled(state.busy || !remote.pending.isEmpty || question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            } footer: { Text("Side questions stay out of the conversation.") }
            if !tools.aside.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    Response(text: tools.aside, streaming: state.busy)
                    if !state.busy { CopyAnswer(text: tools.aside).padding(.leading, -7) }
                }
                Button("Quote in draft") {
                    remote.draft += (remote.draft.isEmpty ? "" : "\n\n") + "> " + tools.aside.replacingOccurrences(of: "\n", with: "\n> ") + "\n\n"
                }.disabled(state.busy)
            } else if state.busy { ProgressView() }
        }
    }
}
