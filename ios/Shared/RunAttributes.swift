import ActivityKit
import Foundation

struct RunAttributes: ActivityAttributes {
    enum ContentState: String, Codable, Hashable {
        case working, reviewing, finished, attention, offline
    }
    let started: Date
    static let url = URL(string: "eviq://task")!
}
