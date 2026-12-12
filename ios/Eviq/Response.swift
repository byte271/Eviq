import SwiftUI
import AVFoundation
import NaturalLanguage

struct ReplyBlock {
    var content: AttributedString
    var marker = ""
    var depth = 0
    var heading = 0
    var language: String?
    var quote = false
    var divider = false

    static func parse(_ source: String, streaming: Bool = false) -> [Self] {
        guard let document = try? AttributedString(markdown: source) else {
            return [Self(content: AttributedString(source))]
        }
        var seen = Set<Int>()
        let blocks = document.runs[\.presentationIntent].map { intent, range in
            var block = Self(content: AttributedString(document[range]))
            block.content.presentationIntent = nil
            var item: Int?
            for component in intent?.components ?? [] {
                switch component.kind {
                case .header(let level): block.heading = level
                case .codeBlock(let info): block.language = info ?? ""
                case .blockQuote: block.quote = true
                case .thematicBreak: block.divider = true
                case .listItem(let number):
                    if block.depth == 0, seen.insert(component.identity).inserted { item = number }
                    block.depth += 1
                case .orderedList:
                    if let item, block.depth == 1 { block.marker = "\(item)." }
                case .unorderedList:
                    if item != nil, block.depth == 1 { block.marker = "•" }
                default: break
                }
            }
            return block
        }
        // Complete a partial inline span only for display. Fenced code and clipboard data stay literal.
        if streaming, let last = blocks.last, last.language == nil,
           let tail = source.split(separator: "\n", omittingEmptySubsequences: false).last,
           let match = tail.firstMatch(of: #/(?:^|[\s(])(\*{1,2}|__|~~|\x60{1,2})([^\s*\x60_~][^*\x60_~]*)?([*\x60_~]?)$/#) {
            let delimiter = String(match.1)
            if !match.3.isEmpty {
                guard delimiter.count == 2, delimiter.hasPrefix(match.3), match.2 != nil else { return blocks }
                return parse(source + match.3)
            }
            if match.2 == nil {
                return parse(String(source.dropLast(delimiter.count)))
            }
            return parse(source.replacing(#/\s+$/#, with: "") + delimiter)
        }
        return blocks
    }
}

struct Response: View, Equatable {
    let text: String
    var streaming = false

    var body: some View {
        let blocks = ReplyBlock.parse(text, streaming: streaming)
        VStack(alignment: .leading, spacing: 0) {
            ForEach(blocks.indices, id: \.self) { index in
                let block = blocks[index]
                let inList = index > 0 && block.depth > 0 && blocks[index - 1].depth > 0
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    if block.quote { Capsule().fill(.secondary.opacity(0.4)).frame(width: 3) }
                    if block.depth > 0 {
                        Text(block.marker).foregroundStyle(.secondary).monospacedDigit()
                            .frame(minWidth: 16, alignment: .trailing)
                    }
                    if let language = block.language {
                        code(String(block.content.characters), language: language)
                    } else if block.divider {
                        Divider()
                    } else {
                        Text(block.content)
                            .font(block.heading == 0 ? .body : block.heading == 1 ? .title3.weight(.semibold) : .headline)
                            .lineSpacing(2.5)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                }
                .padding(.leading, CGFloat(min(4, max(0, block.depth - 1))) * 16)
                .padding(.top, index == 0 ? 0 : inList ? 6 : 13)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func code(_ raw: String, language: String) -> some View {
        let source = raw.hasSuffix("\n") ? String(raw.dropLast()) : raw
        return VStack(spacing: 0) {
            HStack {
                Text(language.isEmpty ? "Code" : language)
                    .font(.caption.weight(.medium)).foregroundStyle(.secondary).lineLimit(1)
                Spacer()
                CopyAnswer(text: source, forCode: true)
            }.padding(.leading, 14).padding(.trailing, 2)
            Divider()
            ScrollView(.horizontal) {
                Text(verbatim: source).font(.callout.monospaced()).lineSpacing(3)
                    .fixedSize().textSelection(.enabled).padding(14)
            }
        }.background(.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 17))
    }
}

struct CopyAnswer: View {
    let text: String
    var forCode = false
    @State private var copyID: UUID?
    @Environment(\.accessibilityReduceMotion) private var reduce
    private var copied: Bool { copyID != nil }

    var body: some View {
        Button {
            UIPasteboard.general.string = text
            copyID = UUID()
        } label: {
            Image(systemName: copied ? "checkmark" : "square.on.square")
                .font(.system(size: 15, weight: .medium))
                .foregroundStyle(Color.primary.opacity(copied ? 1 : 0.72))
                .scaleEffect(x: copied ? 1 : -1)
                .contentTransition(reduce ? .identity : .symbolEffect(.replace))
                .frame(width: forCode ? 44 : 32, height: 44).contentShape(Rectangle())
        }
        .buttonStyle(Press())
        .animation(reduce ? nil : .spring(duration: 0.28, bounce: 0.12), value: copied)
        .sensoryFeedback(.success, trigger: copyID) { _, new in new != nil }
        .accessibilityLabel(copied ? "Copied" : forCode ? "Copy code" : "Copy reply")
        .onChange(of: text) { copyID = nil }
        .task(id: copyID) {
            guard copied else { return }
            do { try await Task.sleep(for: .seconds(1.6)) } catch { return }
            copyID = nil
        }
    }
}

@MainActor @Observable
final class Speaker: NSObject, AVSpeechSynthesizerDelegate {
    private let synth = AVSpeechSynthesizer()
    private var last: AVSpeechUtterance?
    private(set) var owner: Int?
    var onFinish: (() -> Void)?

    override init() {
        super.init()
        synth.delegate = self
    }

    func speak(_ text: String, owner: Int) {
        let utterance = AVSpeechUtterance(string: text)
        let language = NLLanguageRecognizer.dominantLanguage(for: text)?.rawValue
        utterance.voice = AVSpeechSynthesisVoice(language: language)
        last = utterance
        self.owner = owner
        synth.speak(utterance)
    }

    func stop() {
        last = nil
        owner = nil
        synth.stopSpeaking(at: .immediate)
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        Task { @MainActor in
            guard utterance === last else { return }
            last = nil
            owner = nil
            onFinish?()
        }
    }
}
