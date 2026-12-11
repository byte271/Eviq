import ActivityKit
import SwiftUI
import WidgetKit

private extension RunAttributes.ContentState {
    var title: String {
        switch self {
        case .working: "Working"
        case .reviewing: "Review needed"
        case .finished: "Task ended"
        case .attention: "Needs attention"
        case .offline: "Open to refresh"
        }
    }

    var symbol: String {
        switch self {
        case .working: "asterisk"
        case .reviewing: "hand.raised.fill"
        case .finished: "checkmark"
        case .attention: "exclamationmark.triangle.fill"
        case .offline: "arrow.clockwise"
        }
    }

    var color: Color {
        switch self {
        case .working: Color(red: 0.65, green: 0.85, blue: 1)
        case .reviewing, .attention: .orange
        case .finished: .mint
        case .offline: .gray
        }
    }
}

private struct Mark: View {
    let phase: RunAttributes.ContentState
    var body: some View {
        Image(systemName: phase.symbol)
            .font(.system(size: 17, weight: .bold))
            .contentTransition(.symbolEffect(.replace))
            .foregroundStyle(phase.color)
            .accessibilityLabel(phase.title)
    }
}

private struct Elapsed: View {
    let started: Date
    var body: some View {
        Text(started, style: .timer)
            .monospacedDigit().lineLimit(1).minimumScaleFactor(0.65)
            .multilineTextAlignment(.trailing)
    }
}

@main
struct EviqLive: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: RunAttributes.self) { context in
            HStack(spacing: 14) {
                Mark(phase: context.state).scaleEffect(1.25)
                    .frame(width: 46, height: 46)
                    .background(context.state.color.opacity(0.14), in: Circle())
                VStack(alignment: .leading, spacing: 3) {
                    Text("Eviq").font(.subheadline.weight(.medium)).foregroundStyle(.secondary)
                    Text(context.state.title).font(.headline)
                }
                Spacer(minLength: 0)
                if context.state == .working {
                    Elapsed(started: context.attributes.started).font(.title3).frame(width: 86)
                } else {
                    Image(systemName: "chevron.right").foregroundStyle(.secondary)
                }
            }
            .padding(18)
            .foregroundStyle(.white)
            .activityBackgroundTint(.black)
            .activitySystemActionForegroundColor(.white)
            .widgetURL(RunAttributes.url)
        } dynamicIsland: { context in
            DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    HStack(spacing: 7) {
                        Mark(phase: context.state)
                        Text("Eviq").font(.headline)
                    }.padding(.leading, 4)
                }
                DynamicIslandExpandedRegion(.trailing) {
                    if context.state == .working {
                        Elapsed(started: context.attributes.started).frame(width: 76)
                            .foregroundStyle(context.state.color)
                    }
                }
                DynamicIslandExpandedRegion(.bottom) {
                    HStack {
                        Text(context.state.title).font(.title3.weight(.medium))
                        Spacer()
                        Image(systemName: "arrow.up.right")
                            .frame(width: 34, height: 34).background(.white.opacity(0.13), in: Circle())
                    }.padding(.horizontal, 8).padding(.top, 5)
                }
            } compactLeading: {
                Mark(phase: context.state)
            } compactTrailing: {
                if context.state == .working {
                    Elapsed(started: context.attributes.started).font(.caption.weight(.medium))
                        .frame(width: 47).foregroundStyle(context.state.color)
                } else {
                    Text("Eviq").font(.caption.weight(.semibold))
                }
            } minimal: {
                Mark(phase: context.state)
            }
            .keylineTint(context.state.color)
            .widgetURL(RunAttributes.url)
        }
    }
}
