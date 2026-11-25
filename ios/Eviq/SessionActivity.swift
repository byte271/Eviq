import SwiftUI

struct ChangedFile: Equatable {
    let path: String
    let kind: String

    init?(_ change: [String: Any]) {
        guard let path = change["path"] as? String, !path.isEmpty, let kind = change["kind"] as? String else { return nil }
        self.path = path
        self.kind = kind
    }
}

extension Item {
    var needsReview: Bool {
        switch kind { case .approval, .question: true; default: false }
    }

    var entry: (label: String, symbol: String, title: String, detail: String)? {
        switch kind {
        case .user(let t): ("You", "person", t, "")
        case .text(let t): ("Eviq", "text.alignleft", t, "")
        case .note(let t): ("Notice", "info.circle", t, "")
        case .thinking: nil
        case .question(_, let qs): ("Question", "questionmark.bubble", qs.map(\.question).joined(separator: " · "), "")
        case .approval(_, let tool, let title, _): ("Approve \(tool)", "hand.raised", title, "")
        case .tool(_, let title, let summary, let failed, let running):
            (running ? "Running" : failed ? "Failed" : "Completed", running ? "circle.dotted" : failed ? "xmark.circle" : "checkmark.circle", title, summary ?? "")
        case .checkpoint(let n, let files):
            ("Checkpoint \(n)", "square.stack.3d.up", "\(files.count) \(files.count == 1 ? "file" : "files") changed", files.map(\.path).joined(separator: "\n"))
        }
    }

    static func matching(_ items: [Item], query: String) -> [Item] {
        let words = query.split(whereSeparator: \.isWhitespace)
        guard !words.isEmpty else { return [] }
        return items.reversed().filter { item in
            guard let entry = item.entry else { return false }
            let fields = [entry.label, entry.title, entry.detail]
            return words.allSatisfy { word in fields.contains { $0.localizedStandardContains(String(word)) } }
        }
    }
}

struct SessionActivity: View {
    let session: Session

    var body: some View {
        let pending = session.items.filter(\.needsReview)
        let operations = session.items.reversed().filter {
            switch $0.kind { case .checkpoint, .tool: true; default: false }
        }
        Group {
            if operations.isEmpty && pending.isEmpty {
                ContentUnavailableView("No activity yet", systemImage: "list.bullet.rectangle",
                                       description: Text("Commands, approvals and file changes appear here as your computer works."))
            } else {
                List {
                    if !pending.isEmpty { Section("Needs review") { links(pending) } }
                    if !operations.isEmpty { Section("Session activity") { links(operations) } }
                }
            }
        }
        .navigationTitle("Activity")
        .navigationDestination(for: UUID.self) { EntryDetail(session: session, id: $0) }
    }
}

struct SessionSearch: View {
    let session: Session
    let query: String

    var body: some View {
        let matches = Item.matching(session.items, query: query)
        Group {
            if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                ContentUnavailableView("Search this session", systemImage: "magnifyingglass",
                                       description: Text("Find messages, commands and changed filenames. Search stays on this iPhone."))
            } else if matches.isEmpty {
                ContentUnavailableView.search(text: query)
            } else {
                List { Section("Results") { links(matches) } }
            }
        }
        .navigationTitle("Search")
        .navigationDestination(for: UUID.self) { EntryDetail(session: session, id: $0) }
    }
}

private func links(_ items: [Item]) -> some View {
    ForEach(items) { item in
        if let entry = item.entry {
            NavigationLink(value: item.id) {
                HStack(alignment: .top, spacing: 12) {
                    Image(systemName: entry.symbol).imageScale(.medium).frame(width: 24).padding(.top, 2)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(entry.label).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                        Text(entry.title).lineLimit(2)
                        if !entry.detail.isEmpty { Text(entry.detail).lineLimit(2).font(.footnote.monospaced()).foregroundStyle(.secondary) }
                    }
                }.padding(.vertical, 5)
            }
        }
    }
}

private struct EntryDetail: View {
    let session: Session
    let id: UUID

    var body: some View {
        if let item = session.items.first(where: { $0.id == id }) {
            ScrollView {
                if case .checkpoint(_, let files) = item.kind {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(files, id: \.path) { file in
                            VStack(alignment: .leading, spacing: 4) {
                                Text(file.kind.capitalized).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                                Text(file.path).font(.body.monospaced()).textSelection(.enabled)
                            }.padding(.vertical, 12)
                            Divider()
                        }
                    }.padding(.horizontal, 20)
                } else {
                    TranscriptRow(item: item, session: session).padding(18)
                }
            }
            .navigationTitle(item.entry?.label ?? "Detail").navigationBarTitleDisplayMode(.inline)
        } else {
            ContentUnavailableView("No longer active", systemImage: "tray",
                                   description: Text("Return to the session for the latest activity."))
        }
    }
}
