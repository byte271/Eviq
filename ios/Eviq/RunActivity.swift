import ActivityKit
import UIKit

@MainActor
final class RunActivity {
    typealias Phase = RunAttributes.ContentState
    private var current = Activity<RunAttributes>.activities.first
    private var phase: Phase?
    private var updates: Task<Void, Never>?

    // Only publish state transitions. Chat text and workspace paths stay off the lock screen.
    func sync(_ workspace: Workspace) {
        guard workspace.busy || workspace.approval != nil else {
            end(workspace.issue.isEmpty ? .finished : .attention)
            return
        }
        let next: Phase = workspace.approval == nil ? .working : .reviewing
        if current != nil {
            update(next)
        } else if UIApplication.shared.applicationState == .active,
                  ActivityAuthorizationInfo().areActivitiesEnabled {
            current = try? Activity.request(attributes: RunAttributes(started: Date()),
                                            content: ActivityContent(state: next, staleDate: nil),
                                            pushType: nil)
            phase = next
        }
    }

    func update(_ next: Phase) {
        guard let current, next != phase else { return }
        phase = next
        let previous = updates
        updates = Task {
            await previous?.value
            await current.update(ActivityContent(state: next, staleDate: nil))
        }
    }

    func end(_ result: Phase? = nil) {
        guard let current else { return }
        self.current = nil
        phase = nil
        let previous = updates
        updates = Task {
            await previous?.value
            let final = result.map { ActivityContent(state: $0, staleDate: nil) }
            await current.end(final, dismissalPolicy: result == nil ? .immediate : .after(Date().addingTimeInterval(45)))
        }
    }
}
