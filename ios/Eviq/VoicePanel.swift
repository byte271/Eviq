import AVFoundation
import SwiftUI

struct VoicePanel: View {
    let voice: Voice
    let close: () -> Void
    let insert: (String) -> Void
    @State private var start = Date()
    @Environment(\.openURL) private var openURL
    @Environment(\.accessibilityReduceMotion) private var reduce

    private var status: String {
        switch voice.phase {
        case .starting: "Starting voice mode…"
        case .listening: "Listening…"
        case .paused: "Microphone off"
        case .answering: voice.turn.answer.isEmpty ? "Thinking…" : "Speaking"
        case .failed: "Voice unavailable"
        }
    }

    var body: some View {
        VStack(spacing: 10) {
            HStack {
                Text(status).contentTransition(.opacity)
                Spacer()
                if voice.phase != .failed { Text(start, style: .timer).monospacedDigit().fixedSize() }
            }.font(.caption.weight(.medium)).foregroundStyle(.secondary)
            .padding(.horizontal, 7)
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if !voice.turn.question.isEmpty {
                        Text(verbatim: voice.turn.question).foregroundStyle(.secondary)
                    }
                    if !voice.turn.answer.isEmpty { Text(verbatim: voice.turn.answer) }
                    if !voice.caption.isEmpty { Text(verbatim: voice.caption) }
                    if !voice.issue.isEmpty {
                        Text(voice.issue)
                        if voice.needsSettings, let url = URL(string: UIApplication.openSettingsURLString) {
                            Button("Open Settings") { openURL(url) }.fontWeight(.semibold)
                        }
                    } else if !voice.modelStatus.isEmpty {
                        Text(voice.modelStatus).font(.subheadline).foregroundStyle(.secondary)
                    } else if voice.input.isEmpty {
                        Text("Ask Apple Intelligence about this conversation.")
                    }
                }.lineSpacing(2).frame(maxWidth: .infinity, alignment: .leading)
            }.defaultScrollAnchor(.bottom)
                .frame(maxHeight: voice.input.isEmpty ? 90 : 148)
                .padding(.horizontal, 7)
            if !voice.input.isEmpty {
                Button { insert(voice.input) } label: {
                    Label("Add to draft", systemImage: "text.badge.plus")
                        .font(.subheadline.weight(.medium)).frame(minHeight: 36)
                }
            }
            HStack(spacing: 12) {
                if voice.phase == .failed {
                    Spacer()
                } else {
                    microphone
                    VoiceWave(voice: voice)
                }
                Button(action: close) {
                    Image(systemName: "phone.down.fill").foregroundStyle(.white)
                        .frame(width: 46, height: 46).background(.red, in: Circle())
                }.accessibilityLabel("End voice mode")
            }
        }
        .padding(13).padding(.top, 6)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 34))
        .crystal(RoundedRectangle(cornerRadius: 34))
        .padding(.horizontal, 14).padding(.vertical, 8)
        .animation(reduce ? nil : .spring(duration: 0.3), value: voice.phase)
        .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.interruptionNotification)) { event in
            if event.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt == AVAudioSession.InterruptionType.began.rawValue {
                close()
            }
        }
    }

    private var microphone: some View {
        Button { voice.toggle() } label: {
            Image(systemName: voice.phase == .paused ? "mic.slash.fill" : voice.phase == .answering ? "stop.fill" : "mic.fill")
                .contentTransition(.symbolEffect(.replace))
                .frame(width: 46, height: 46).background(.primary.opacity(0.1), in: Circle())
        }
        .disabled(voice.phase == .starting)
        .accessibilityLabel(voice.phase == .answering ? "Interrupt" : voice.phase == .paused ? "Unmute" : "Mute")
    }
}

private struct VoiceWave: View {
    let voice: Voice
    @Environment(\.accessibilityReduceMotion) private var reduce

    var body: some View {
        let active = !reduce && (voice.phase == .listening || voice.phase == .answering)
        TimelineView(.animation(minimumInterval: 1 / 30, paused: !active)) { tick in
            Canvas { context, size in
                let t = tick.date.timeIntervalSinceReferenceDate * 4
                let amount = voice.phase == .answering ? 0.7 : Double(voice.level)
                let amplitude = active ? 2 + 15 * amount : 0
                let width = max(1, Double(size.width))
                for x in stride(from: 0.0, to: width, by: 3.5) {
                    let position = x / width
                    let wave = sin(13 * position - t) * sin(position * Double.pi)
                    let offset = wave * amplitude * (0.8 + 0.2 * sin(21 * position + t))
                    for row in -3...3 {
                        let y = Double(size.height) / 2 + offset + Double(row) * 3
                        let dot = CGRect(x: x, y: y, width: 2, height: 2)
                        context.fill(Path(ellipseIn: dot), with: .color(.primary.opacity(0.86 / Double(1 + row * row))))
                    }
                }
            }
        }.frame(height: 46).accessibilityHidden(true)
    }
}
