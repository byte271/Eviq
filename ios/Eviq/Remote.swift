import SwiftUI

@Observable @MainActor
final class Remote {
    enum Screen { case intro, pair, verifying, success, chat }
    var screen: Screen = .intro
    var workspace: Workspace?
    var pair: Pairing?
    var verification = ""
    private(set) var invalidCodes = 0
    var problem = ""
    var draft = ""
    var waiting = false
    var online = false
    private(set) var outgoing = ""
    private(set) var pending = ""
    private var channel: Channel?
    private var generation = UUID()
    private var retry = 0
    private var active = true
    private var acceptedAt: Date?
    private let activity = RunActivity()
    private var backgroundTask: UIBackgroundTaskIdentifier = .invalid

    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }

    func resume() {
        active = true
        endBackgroundTask()
        if online, let workspace { activity.sync(workspace) }
        guard channel == nil, let credentials = pair ?? Pairing.saved() else { return }
        pair = credentials
        screen = .chat
        connect(credentials)
    }

    func suspend() {
        active = false
        if online && workspace?.busy == true {
            backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "Finish Eviq update") { [weak self] in
                self?.pauseLink()
            }
            if backgroundTask != .invalid { return }
        }
        pauseLink()
    }

    private func pauseLink() {
        activity.update(.offline)
        disconnect()
        if pair == nil && screen == .verifying { screen = .pair }
    }

    func forget() {
        activity.end()
        disconnect()
        Pairing.forget()
        pair = nil
        workspace = nil
        problem = ""
        draft = ""
        retry = 0
        withAnimation(.settle) { screen = .pair }
    }

    func disconnect() {
        endBackgroundTask()
        generation = UUID()
        channel?.cancel()
        channel = nil
        online = false
        waiting = false
        if !pending.isEmpty {
            recover("Connection interrupted. Check the conversation before sending again.")
        }
    }

    func connect(_ credentials: Pairing) {
        disconnect()
        guard !credentials.token.isEmpty || Pairing.isLocal(credentials.host) else {
            problem = "Join the same local network as your computer to pair."
            return
        }
        let id = generation
        problem = ""
        verification = ""
        waiting = true
        let client = Channel(credentials, retry: retry) { [weak self] event in
            DispatchQueue.main.async {
                guard let self, self.generation == id else { return }
                self.handle(event, id: id)
            }
        }
        channel = client
        client.start()
        let timeout: Double = credentials.code.isEmpty ? 15 : 55
        DispatchQueue.main.asyncAfter(deadline: .now() + timeout) { [weak self] in
            guard let self, generation == id, waiting else { return }
            handle(.closed("No response from Eviq. Check your computer and try again."), id: id)
        }
    }

    private func handle(_ event: Channel.Event, id: UUID) {
        switch event {
        case .invalidCode:
            disconnect()
            invalidCodes += 1
        case .compare(let digits):
            verification = digits
            withAnimation(.settle) { screen = .verifying }
        case .paired(let credentials):
            let fresh = pair == nil
            pair = credentials
            retry = 0
            if fresh {
                if !credentials.save() { problem = "This link is available until you close the app." }
                Touch.shared.paired()
                withAnimation(.settle) { screen = .success }
                acceptedAt = Date()
            }
        case .state(let value):
            if pending == value.ack.id && !pending.isEmpty {
                if value.ack.error.isEmpty { pending = ""; outgoing = "" }
                else { recover(value.ack.error) }
            }
            if value.session != workspace?.session, let old = workspace, !old.session.isEmpty {
                draft = ""
            }
            workspace = value
            online = true
            waiting = false
            activity.sync(value)
            if !active && !value.busy {
                disconnect()
                return
            }
            if screen == .success, let time = acceptedAt {
                acceptedAt = nil
                DispatchQueue.main.asyncAfter(deadline: .now() + max(0, 1.32 + time.timeIntervalSinceNow)) { [weak self] in
                    guard let self, generation == id else { return }
                    withAnimation(.settle) { self.screen = .chat }
                }
            }
        case .closed(let message):
            activity.update(.offline)
            disconnect()
            if pair == nil {
                withAnimation(.settle) { screen = .pair }
                problem = message
            } else {
                screen = .chat
                problem = "The link is offline. Check Eviq on your computer."
                let current = generation
                retry += 1
                if retry <= 5 {
                    DispatchQueue.main.asyncAfter(deadline: .now() + min(12, Double(retry * 2))) { [weak self] in
                        guard let self, current == generation, active else { return }
                        resume()
                    }
                }
            }
        }
    }

    private func recover(_ error: String) {
        if !outgoing.isEmpty { draft = outgoing + (draft.isEmpty ? "" : "\n" + draft) }
        pending = ""
        outgoing = ""
        problem = error
    }

    @discardableResult
    func act(_ type: String, text: String = "") -> String? {
        guard let workspace, online, pending.isEmpty else { return nil }
        let id = UUID().uuidString
        let fields = ["type": type, "scope": workspace.scope, "id": id, "text": text]
        guard Frames.request(fields) != nil, type != "steer" || text.utf8.count <= 12000 else {
            problem = "Shorten the message and try again."
            return nil
        }
        pending = id
        problem = ""
        if type == "send" || type == "steer" || type == "later" {
            outgoing = text
            draft = ""
        }
        channel?.send(fields)
        DispatchQueue.main.asyncAfter(deadline: .now() + (type == "scan" || type == "model" ? 45 : 12)) { [weak self] in
            guard let self, pending == id else { return }
            recover("No confirmation yet. Check the conversation before trying again.")
        }
        return id
    }
}
