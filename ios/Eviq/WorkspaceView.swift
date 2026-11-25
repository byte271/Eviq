import SwiftUI

struct WorkspaceView: View {
    @State var session: Session
    let unpair: () -> Void
    @State private var query = ""

    var body: some View {
        tabs
            .task { await session.run() }
            .onChange(of: session.lostPairing) { _, lost in if lost { unpair() } }
            .alert("Request not completed", isPresented: Binding(
                get: { session.requestError != nil },
                set: { if !$0 { session.requestError = nil } }
            )) { Button("OK") { session.requestError = nil } } message: {
                Text(session.requestError ?? "")
            }
    }

    @ViewBuilder private var tabs: some View {
        if #available(iOS 26, *) {
            TabView {
                Tab("Home", systemImage: "house") { home }
                Tab("Activity", systemImage: "list.bullet.rectangle") { activity }
                Tab("Settings", systemImage: "gearshape") { settings }
                Tab(role: .search) { search }
            }
            .searchable(text: $query, prompt: "Search this session")
            .tabViewSearchActivation(.searchTabSelection)
        } else {
            TabView {
                home.tabItem { Label("Home", systemImage: "house") }
                activity.tabItem { Label("Activity", systemImage: "list.bullet.rectangle") }
                settings.tabItem { Label("Settings", systemImage: "gearshape") }
                NavigationStack {
                    SessionSearch(session: session, query: query)
                        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search this session")
                }.tabItem { Label("Search", systemImage: "magnifyingglass") }
            }
        }
    }

    private var home: some View { NavigationStack { ChatView(session: session) } }
    private var activity: some View { NavigationStack { SessionActivity(session: session) } }
    private var settings: some View { NavigationStack { WorkspaceSettings(session: session, unpair: unpair) } }
    private var search: some View { NavigationStack { SessionSearch(session: session, query: query) } }
}

struct ModelMenu: View {
    let session: Session
    @State private var editing = false
    @State private var other = ""

    var body: some View {
        Menu {
            Section("Current & recent") {
                ForEach(session.recentModels, id: \.self) { model in
                    Button {
                        if model != session.model { Task { await session.setModel(model) } }
                    } label: {
                        if model == session.model { Label(model, systemImage: "checkmark") }
                        else { Text(model) }
                    }
                }
            }
            Button("Other model…", systemImage: "keyboard") {
                other = ""
                editing = true
            }
        } label: {
            HStack(spacing: 5) {
                Text(session.model.isEmpty ? "Model" : session.model).lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.down").imageScale(.small)
            }.font(.subheadline.weight(.medium)).frame(maxWidth: 180, minHeight: 44)
                .fixedSize(horizontal: true, vertical: false)
        }
        .accessibilityLabel("Model, \(session.model)")
        .disabled(session.link != .live || session.busy)
        .alert("Use a model", isPresented: $editing) {
            TextField("Model ID", text: $other).textInputAutocapitalization(.never).autocorrectionDisabled()
            Button("Cancel", role: .cancel) {}
            Button("Use model") { Task { await session.setModel(trimmed) } }
                .disabled(trimmed.isEmpty || trimmed.utf8.count > 200)
        } message: { Text("Enter a model ID supported by the provider on your computer.") }
    }

    private var trimmed: String { other.trimmingCharacters(in: .whitespacesAndNewlines) }
}

private struct WorkspaceSettings: View {
    let session: Session
    let unpair: () -> Void
    @State private var confirming = false

    var body: some View {
        Form {
            Section("Paired computer") {
                LabeledContent("Connection", value: session.connectionLabel)
                VStack(alignment: .leading, spacing: 5) {
                    Text("Workspace")
                    Text(session.workspace.isEmpty ? "Not available" : session.workspace)
                        .font(.footnote.monospaced()).foregroundStyle(.secondary).textSelection(.enabled)
                }
            }
            Section("Session") {
                LabeledContent("Model") { ModelMenu(session: session) }
                LabeledContent("Permission mode", value: session.mode.isEmpty ? "Not available" : session.mode)
            }
            Section {
                Button("Unpair this iPhone") { confirming = true }
                    .confirmationDialog("Unpair this iPhone?", isPresented: $confirming, titleVisibility: .visible) {
                        Button("Unpair", role: .destructive, action: unpair)
                        Button("Cancel", role: .cancel) {}
                    } message: { Text("To reconnect, scan the pairing code on your computer.") }
            } footer: { Text("Eviq by Eusophic") }
        }
        .navigationTitle("Settings")
    }
}
