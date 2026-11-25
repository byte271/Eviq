import Foundation
import Observation

struct Question: Hashable, Sendable {
    let question: String
    let options: [String]
    let multiple: Bool
}

struct Item: Identifiable, Equatable {
    enum Kind: Equatable {
        case user(String)
        case text(String)
        case thinking(String)
        case tool(callID: String, title: String, summary: String?, failed: Bool, running: Bool)
        case checkpoint(Int, [ChangedFile])
        case note(String)
        case approval(id: Int, tool: String, title: String, input: String)
        case question(id: Int, questions: [Question])
    }

    let id = UUID()
    var kind: Kind
}

/// The conversation as the computer reports it. Every event replays from the server on
/// (re)connect, so this holds no state the server does not.
@MainActor @Observable
final class Session {
    let client: Client
    private(set) var items: [Item] = []
    private(set) var busy = false
    private(set) var started = Date()
    private(set) var workspace = ""
    private(set) var mode = ""
    private(set) var model = ""
    /// `ask` calls show as question cards, so their tool rows are left out.
    private var asks: Set<String> = []
    private(set) var recentModels = UserDefaults.standard.stringArray(forKey: "recentModels") ?? []
    private(set) var link: Link = .connecting
    private(set) var lostPairing = false
    private(set) var replying = Set<Int>()
    var requestError: String?

    var folder: String { workspace.isEmpty ? "Your workspace" : URL(fileURLWithPath: workspace).lastPathComponent }
    var connectionLabel: String {
        switch link {
        case .connecting: "Connecting…"
        case .live: "Connected"
        case .offline: "Offline"
        }
    }

    enum Link: Equatable { case connecting, live, offline(String) }

    init(pairing: Pairing) {
        client = Client(pairing: pairing)
    }

    func run() async {
        var wait: UInt64 = 500_000_000
        while !Task.isCancelled {
            do {
                let s = try await client.state()
                updateState(s)
                items.removeAll()
                asks.removeAll()
                link = s["stream_ready"] as? Bool == true ? .connecting : .live
                wait = 500_000_000
                for try await data in client.events() {
                    if let event = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                        apply(event)
                    }
                }
                link = .connecting
            } catch Client.Failure.rejected {
                lostPairing = true
                return
            } catch {
                link = .offline(error.localizedDescription)
            }
            try? await Task.sleep(nanoseconds: wait)
            wait = min(wait * 2, 8_000_000_000)
        }
    }

    func send(_ text: String) async -> Bool { await submit("prompt", ["text": text]) }

    private func updateState(_ s: [String: Any]) {
        workspace = s["workspace"] as? String ?? ""
        mode = s["mode"] as? String ?? ""
        remember(s["model"] as? String ?? "")
        busy = s["busy"] as? Bool ?? false
    }

    func setModel(_ m: String) async {
        await submit("model", ["model": m])
    }

    /// The model list is a convenience kept on this phone; the computer decides what a name means.
    private func remember(_ m: String) {
        guard !m.isEmpty, model != m else { return }
        model = m
        recentModels = Array(([m] + recentModels.filter { $0 != m }).prefix(6))
        UserDefaults.standard.set(recentModels, forKey: "recentModels")
    }

    @discardableResult private func submit(_ route: String, _ body: [String: Any]) async -> Bool {
        guard link == .live else { requestError = "Reconnect to your computer, then try again."; return false }
        do {
            let data = try JSONSerialization.data(withJSONObject: body)
            let code = try await client.post(route, data)
            switch code {
            case 200..<300: return true
            case 409: requestError = "Wait for the current task to finish."
            case 404: requestError = "This request is no longer waiting."
            default: requestError = "The computer returned HTTP \(code)."
            }
        } catch Client.Failure.rejected { lostPairing = true }
        catch { requestError = "Could not confirm the request. Check Activity before retrying." }
        return false
    }

    func stop() async { await submit("interrupt", [:]) }

    func reply(_ id: Int, _ response: [String: Any]) async {
        guard replying.insert(id).inserted else { return }
        defer { replying.remove(id) }
        await submit("reply", response.merging(["id": id]) { _, new in new })
    }

    func apply(_ e: [String: Any]) {
        let str = { (k: String) in e[k] as? String ?? "" }
        switch str("type") {
        case "ready":
            guard let state = e["state"] as? [String: Any] else { return }
            updateState(state)
            link = .live
        case "busy":
            items.append(Item(kind: .user(str("prompt"))))
            busy = true
            started = Date()
        case "text":
            if case .text(let t)? = items.last?.kind { items[items.count - 1].kind = .text(t + str("text")) }
            else { items.append(Item(kind: .text(str("text")))) }
        case "thinking":
            if case .thinking(let t)? = items.last?.kind { items[items.count - 1].kind = .thinking(t + str("text")) }
            else { items.append(Item(kind: .thinking(str("text")))) }
        case "call" where str("tool") == "ask":
            asks.insert(str("id"))
        case "result" where asks.remove(str("id")) != nil:
            break
        case "call":
            items.append(Item(kind: .tool(callID: str("id"), title: str("title"), summary: nil, failed: false, running: true)))
        case "result":
            let outcome = e["outcome"] as? [String: Any] ?? [:]
            let title = str("title")
            var summary = outcome["summary"] as? String ?? ""
            if summary.hasPrefix(title + " ") {
                summary = String(summary.dropFirst(title.count)).trimmingCharacters(in: CharacterSet(charactersIn: " →"))
            }
            let failed = outcome["error"] as? Bool ?? false
            let done = Item.Kind.tool(callID: str("id"), title: title, summary: summary, failed: failed, running: false)
            if let i = items.lastIndex(where: { if case .tool(str("id"), _, _, _, true) = $0.kind { true } else { false } }) {
                items[i].kind = done
            } else {
                items.append(Item(kind: done))
            }
        case "checkpoint":
            let files = (e["changes"] as? [[String: Any]] ?? []).compactMap(ChangedFile.init)
            items.append(Item(kind: .checkpoint(e["n"] as? Int ?? 0, files)))
        case "notice":
            items.append(Item(kind: .note(str("text"))))
        case "approval":
            // The card names the command, so a pending row with the same title would repeat it.
            if let i = items.lastIndex(where: { if case .tool(_, str("title"), _, _, true) = $0.kind { true } else { false } }) {
                items.remove(at: i)
            }
            let input = (try? JSONSerialization.data(withJSONObject: e["input"] ?? [:], options: [.prettyPrinted, .sortedKeys]))
                .flatMap { String(data: $0, encoding: .utf8) } ?? ""
            items.append(Item(kind: .approval(id: e["id"] as? Int ?? 0, tool: str("tool"), title: str("title"), input: input)))
        case "question":
            let qs = (e["questions"] as? [[String: Any]] ?? []).map {
                Question(question: $0["question"] as? String ?? "", options: $0["options"] as? [String] ?? [],
                         multiple: $0["multiple"] as? Bool ?? false)
            }
            items.append(Item(kind: .question(id: e["id"] as? Int ?? 0, questions: qs)))
        case "replied":
            let id = e["id"] as? Int
            items.removeAll {
                switch $0.kind {
                case .approval(let i, _, _, _), .question(let i, _): i == id
                default: false
                }
            }
        case "interrupted":
            items.removeAll { if case .approval = $0.kind { true } else if case .question = $0.kind { true } else { false } }
            items.append(Item(kind: .note("Stopped.")))
        case "model":
            remember(str("model"))
        case "done":
            busy = false
        case "error":
            items.append(Item(kind: .note(str("text"))))
            busy = false
        default:
            break
        }
    }
}
