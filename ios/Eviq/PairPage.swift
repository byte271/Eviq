import SwiftUI
import AVFoundation
import Network

struct PairPage: View {
    @Bindable var remote: Remote
    @State private var manual = false
    @State private var camera = false
    @FocusState private var typing: Bool
    @State private var hover = false
    @Environment(\.accessibilityReduceMotion) private var reduce

    private func back() {
        typing = false
        remote.disconnect()
        remote.problem = ""
        withAnimation(reduce ? .easeOut(duration: 0.18) : .settle) {
            if manual || camera { manual = false; camera = false }
            else { remote.screen = .intro }
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Button(action: back) {
                    Image(systemName: "chevron.left").font(.headline).frame(width: 45, height: 45).crystal(Circle())
                }.accessibilityLabel("Back")
                Spacer()
                if manual, typing {
                    Button { typing = false } label: {
                        Text("Done").font(.headline)
                            .padding(.horizontal, 18).frame(height: 45).crystal(Capsule())
                    }
                    .transition(.opacity)
                } else {
                    Menu {
                        AppearancePicker()
                    } label: {
                        Image(systemName: "circle.lefthalf.filled").font(.headline)
                            .frame(width: 45, height: 45).crystal(Circle())
                    }.accessibilityLabel("Appearance")
                }
            }.padding(.horizontal, 18).padding(.top, 6)
            GeometryReader { proxy in
                ScrollView {
                    VStack(spacing: 20) {
                        Spacer(minLength: 4)
                        if manual {
                            CodeEntry(remote: remote, typing: $typing).transition(.blurReplace)
                        } else {
                            illustration.frame(height: min(260, proxy.size.height * 0.32))
                            VStack(spacing: 12) {
                                Text("Pair your computer").font(.largeTitle.weight(.semibold)).tracking(-1.2)
                                    .minimumScaleFactor(0.72).lineLimit(1)
                                Text("Open Settings → Remote in Eviq on your computer and choose Pair.")
                                    .font(.body).foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        if !remote.problem.isEmpty && !camera {
                            Text(remote.problem).foregroundStyle(.red).font(.callout).transition(.blurReplace)
                        }
                        Spacer(minLength: 0)
                        VStack(spacing: 14) {
                            if !manual {
                                Text("Connect both devices to the same local network to pair.")
                                    .font(.footnote).foregroundStyle(.secondary).padding(.bottom, 6)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            if remote.waiting && !camera {
                                Button { remote.disconnect() } label: {
                                    HStack { ProgressView(); Text("Cancel pairing") }.frame(height: 58)
                                }
                            } else if manual {
                                Button {
                                    typing = false
                                    remote.problem = ""
                                    withAnimation(.settle) { manual = false; camera = true }
                                } label: {
                                    Label("Scan QR code", systemImage: "qrcode.viewfinder").font(.headline).frame(height: 44)
                                }
                            } else {
                                Button {
                                    remote.problem = ""
                                    withAnimation(reduce ? .easeOut(duration: 0.18) : .smooth(duration: 0.46)) { camera = true }
                                } label: {
                                    Label("Scan QR code", systemImage: "qrcode.viewfinder").actionPill()
                                }
                                Button {
                                    remote.problem = ""
                                    withAnimation(.settle) { manual = true }
                                } label: { Text("Enter code manually").font(.headline).frame(height: 44) }
                            }
                        }
                    }
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: .infinity, minHeight: proxy.size.height - 24)
                    .padding(.horizontal, 27).padding(.bottom, 18)
                }.scrollDismissesKeyboard(.interactively).scrollBounceBehavior(.basedOnSize)
            }
        }
        .background {
            Atmosphere().opacity(0.36).ignoresSafeArea(.keyboard)
        }
        .buttonStyle(Press())
        .animation(.settle, value: remote.waiting)
        .animation(.settle, value: remote.problem)
        .gesture(DragGesture(minimumDistance: 32).onEnded { drag in
            if drag.startLocation.x < 35 && drag.translation.width > 70 { back() }
        })
        .accessibilityHidden(camera)
        .allowsHitTesting(!camera)
        .overlay {
            if camera {
                ScanPage(remote: remote, close: back) {
                    remote.disconnect()
                    remote.problem = ""
                    withAnimation(reduce ? .easeOut(duration: 0.18) : .settle) {
                        camera = false
                        manual = true
                    }
                }
                .transition(reduce ? .opacity : .scale(scale: 1.08).combined(with: .opacity))
            }
        }
    }

    private var illustration: some View {
        ZStack {
            ForEach(0..<3) { i in
                Circle().stroke(.primary.opacity(0.13 - 0.03 * Double(i)), lineWidth: 0.8)
                    .scaleEffect(0.63 + CGFloat(i) * 0.23)
            }
            Image("Decal0").resizable().scaledToFit().padding(28)
                .rotationEffect(.degrees(hover ? -8 : -4)).offset(y: hover ? -6 : 4)
            Image("Decal1").resizable().scaledToFit().frame(width: 51)
                .offset(x: hover ? 80 : 87, y: hover ? 52 : 64)
        }
        .shadow(color: .black.opacity(0.14), radius: 7, y: 8)
        .onAppear {
            if !reduce { withAnimation(.easeInOut(duration: 2.7).repeatForever()) { hover = true } }
        }
        .accessibilityHidden(true)
    }

}

private struct NearbyComputer: Identifiable, Equatable {
    let name: String
    let host: String
    let pin: String
    var id: String { pin }

    init?(_ result: NWBrowser.Result) {
        guard case let .service(name, _, _, _) = result.endpoint,
              case let .bonjour(txt) = result.metadata,
              let ip = txt["ip"], Pairing.isLocal(ip),
              let fingerprint = txt["pin"],
              fingerprint.wholeMatch(of: #/[A-Za-z0-9_-]{43}/#) != nil else { return nil }
        self.name = name
        host = ip
        pin = fingerprint
    }
}

private struct CodeEntry: View {
    let remote: Remote
    var typing: FocusState<Bool>.Binding
    @Environment(\.accessibilityReduceMotion) private var reduce
    @Environment(\.scenePhase) private var phase
    @State private var browser: NWBrowser?
    @State private var computers: [NearbyComputer] = []
    @State private var selected = ""
    @State private var blocked = false
    @State private var code = ""
    @State private var incorrect = false

    private var computer: NearbyComputer? {
        computers.first { $0.pin == selected }
    }

    private func browse() {
        browser?.cancel()
        blocked = false
        let search = NWBrowser(for: .bonjourWithTXTRecord(type: "_eviq._tcp", domain: "local."), using: .tcp)
        browser = search
        search.stateUpdateHandler = { [weak search] state in
            guard let search, browser === search else { return }
            switch state {
            case .failed, .waiting: blocked = true
            case .ready: blocked = false
            default: break
            }
        }
        search.browseResultsChangedHandler = { [weak search] results, _ in
            guard let search, browser === search else { return }
            var seen = Set<String>()
            computers = results.compactMap(NearbyComputer.init)
                .filter { seen.insert($0.pin).inserted }
                .sorted { $0.name < $1.name }
            if computer == nil {
                selected = computers.count == 1 ? computers[0].pin : ""
            }
        }
        search.start(queue: .main)
    }

    private func stop() {
        browser?.cancel()
        browser = nil
        computers = []
        selected = ""
    }

    var body: some View {
        VStack(spacing: 20) {
            Text("Enter pairing code").font(.largeTitle.weight(.semibold)).tracking(-1)
                .minimumScaleFactor(0.72).lineLimit(1)
            Text("On your computer, open Settings → Remote and choose Pair.")
                .font(.callout).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            if blocked {
                Text("Allow Local Network access in Settings and check your Wi-Fi connection.")
                    .font(.callout).foregroundStyle(.secondary)
                Button("Try again", action: browse)
            } else if computers.isEmpty {
                HStack(spacing: 10) {
                    ProgressView()
                    Text("Looking for Eviq on your local network…")
                }.font(.callout).foregroundStyle(.secondary)
            } else if computers.count > 1 {
                Picker("Computer", selection: $selected) {
                    Text("Choose a computer").tag("")
                    ForEach(computers) { computer in Text(computer.name).tag(computer.pin) }
                }.pickerStyle(.menu).disabled(remote.waiting)
            } else if let computer {
                Label(computer.name, systemImage: "desktopcomputer").font(.callout.weight(.medium))
            }
            digits
            if incorrect {
                Text("Incorrect code. Try again.").foregroundStyle(.red).font(.callout)
                    .accessibilityAddTraits(.isStaticText)
            }
        }
        .onChange(of: phase, initial: true) { _, value in
            if value == .active && browser == nil { browse() }
            if value == .background { stop() }
        }
        .onDisappear { stop() }
        .onChange(of: selected) { _, _ in
            code = ""
            incorrect = false
            typing.wrappedValue = computer != nil && !remote.waiting
        }
        .onChange(of: remote.invalidCodes) { _, _ in
            incorrect = true
            code = ""
            typing.wrappedValue = true
            UIAccessibility.post(notification: .announcement, argument: "Incorrect code. Try again.")
        }
        .onChange(of: remote.waiting) { _, waiting in
            if !waiting && remote.screen == .pair { code = "" }
        }
    }

    private var digits: some View {
        let characters = Array(code)
        let shake = !reduce
        return ZStack {
            HStack(spacing: 5) {
                ForEach(0..<8) { i in
                    if i == 4 { Color.clear.frame(width: 4, height: 1) }
                    let active = typing.wrappedValue && characters.count == i
                    Text(i < characters.count ? String(characters[i]) : "")
                        .font(.title2.weight(.semibold).monospacedDigit())
                        .contentTransition(.numericText()).frame(maxWidth: .infinity, minHeight: 52)
                        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12)
                            .stroke(incorrect ? Color.red : .primary.opacity(active ? 0.7 : 0.10),
                                    lineWidth: incorrect ? 1.8 : 1))
                        .scaleEffect(!reduce && characters.count == i + 1 ? 1.055 : 1)
                }
            }.accessibilityHidden(true)
            TextField("Pairing code", text: $code)
                .keyboardType(.numberPad).textContentType(.oneTimeCode)
                .focused(typing).foregroundStyle(.clear).tint(.clear).opacity(0.011).frame(height: 52)
                .onChange(of: code) { _, value in
                    let digits = String(value.filter { $0.isASCII && $0.isNumber }.prefix(8))
                    guard digits == value else { code = digits; return }
                    guard !digits.isEmpty, !remote.waiting, let computer else { return }
                    incorrect = false
                    remote.problem = ""
                    if digits.count == 8 {
                        remote.connect(Pairing(host: computer.host, pin: computer.pin, token: "", code: digits))
                    }
                }
        }
        .contentShape(Rectangle()).onTapGesture { typing.wrappedValue = true }
        .disabled(computer == nil || blocked)
        .allowsHitTesting(!remote.waiting)
        .opacity(computer == nil ? 0.42 : 1)
        .sensoryFeedback(.selection, trigger: code.count) { _, next in next > 0 && next < 8 }
        .sensoryFeedback(.error, trigger: remote.invalidCodes)
        .animation(.snappy(duration: 0.21), value: code)
        .keyframeAnimator(initialValue: CGFloat.zero, trigger: remote.invalidCodes) { view, x in
            view.offset(x: shake ? x : 0)
        } keyframes: { _ in
            CubicKeyframe(-9, duration: 0.055)
            CubicKeyframe(8, duration: 0.075)
            CubicKeyframe(-6, duration: 0.07)
            CubicKeyframe(4, duration: 0.065)
            CubicKeyframe(0, duration: 0.08)
        }
    }
}

struct LinkConfirmation: View {
    let remote: Remote
    @State private var ripple = false
    @Environment(\.accessibilityReduceMotion) private var reduce
    var success: Bool { remote.pair != nil }

    var body: some View {
        VStack(spacing: 26) {
            ZStack {
                ForEach(0..<3) { i in
                    Circle().stroke(.primary.opacity(ripple ? 0 : 0.28), lineWidth: 1.3)
                        .scaleEffect(ripple && !reduce ? 2.9 : 1)
                        .animation(.easeOut(duration: 0.94).delay(0.12 * Double(i)), value: ripple)
                }
                Image(systemName: success ? "checkmark" : "lock")
                    .font(.system(size: 43, weight: .medium)).contentTransition(.symbolEffect(.replace))
                    .frame(width: 108, height: 108).crystal(Circle())
                    .overlay {
                        Circle().stroke(LinearGradient(colors: [.white, .clear, .white.opacity(0.72)],
                                                      startPoint: .topLeading, endPoint: .bottomTrailing), lineWidth: 1.2)
                    }
                    .scaleEffect(ripple || reduce ? 1 : 1.3)
            }.frame(width: 110, height: 110).padding(.bottom, 22)
            Text(success ? "Connected" : remote.verification)
                .font(.system(size: 38, weight: .medium, design: .rounded)).monospacedDigit()
                .tracking(success ? -1 : 6)
            if !success {
                Text("Choose Allow on your computer only if both numbers match.").multilineTextAlignment(.center)
                Button("Cancel") { remote.disconnect(); remote.screen = .pair }
            }
        }
        .padding(32).frame(maxWidth: .infinity, maxHeight: .infinity)
        .background { Atmosphere() }
        .task(id: success) {
            guard success else { return }
            withAnimation(.spring(duration: 0.56, bounce: 0.38)) { ripple = true }
        }
    }
}

private struct ScanPage: View {
    let remote: Remote
    let close: () -> Void
    let manual: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduce
    @Environment(\.scenePhase) private var phase
    @Environment(\.openURL) private var openURL
    @State private var state = ScanState.requesting
    @State private var invalid = false

    private enum ScanState { case requesting, scanning, denied, unavailable, connecting }

    private var connecting: Bool { state == .connecting && remote.waiting }

    private var message: String {
        if !remote.problem.isEmpty { return remote.problem }
        switch state {
        case .denied: return "Allow camera access in Settings to scan a QR code."
        case .unavailable: return "Camera unavailable. Try again or enter your pairing code."
        case .connecting: return connecting ? "Establishing a secure connection…" : "Pairing interrupted. Try again."
        case .requesting: return "Opening camera…"
        case .scanning:
            return invalid ? "Use the QR code from Eviq Remote." : "On your computer, open Eviq and choose Settings → Remote → Pair."
        }
    }

    private func requestCamera() async {
        guard phase == .active, state != .connecting else { return }
        let allowed = await AVCaptureDevice.requestAccess(for: .video)
        guard !Task.isCancelled, phase == .active else { return }
        withAnimation(.easeOut(duration: 0.22)) {
            if !allowed { state = .denied }
            else if AVCaptureDevice.default(for: .video) == nil { state = .unavailable }
            else { state = .scanning }
        }
    }

    private func read(_ result: String?) {
        guard state == .scanning, phase == .active, remote.screen == .pair else { return }
        guard let result else { state = .unavailable; return }
        guard let link = Pairing.scan(result) else { invalid = true; return }
        state = .connecting
        remote.connect(link)
    }

    var body: some View {
        GeometryReader { geo in
            let height = geo.size.height + geo.safeAreaInsets.top + geo.safeAreaInsets.bottom
            let side = min(geo.size.width * 0.72, height * 0.36)
            let box = CGRect(x: (geo.size.width - side) / 2, y: height * 0.44 - side / 2,
                             width: side, height: side)
            ZStack {
                Color.black
                Image("night").resizable().scaledToFill()
                    .frame(width: geo.size.width, height: height).clipped()
                if state == .scanning && phase == .active {
                    Scanner(box: box, result: read)
                        .transition(.opacity)
                }
                let size = connecting && !reduce ? 108 : side
                LinearGradient(colors: [.black.opacity(0.87), .black.opacity(0.52), .black.opacity(0.87)],
                               startPoint: .top, endPoint: .bottom)
                    .overlay {
                        RoundedRectangle(cornerRadius: connecting ? 54 : 38, style: .continuous)
                            .frame(width: size, height: size).position(x: box.midX, y: box.midY)
                            .blendMode(.destinationOut)
                    }
                    .compositingGroup()
                viewfinder(side: size)
                    .position(x: box.midX, y: box.midY)
                VStack(spacing: 0) {
                    HStack {
                        Button {
                            state = .requesting
                            close()
                        } label: {
                            Image(systemName: "xmark").font(.headline)
                                .frame(width: 46, height: 46).crystal(Circle())
                        }.accessibilityLabel("Close scanner")
                        Spacer()
                    }.padding(.top, geo.safeAreaInsets.top + 8)
                    Spacer(minLength: 0)
                    Text(connecting ? "Connecting" : "Scan QR code")
                        .font(.largeTitle.weight(.semibold)).tracking(-1.2)
                        .lineLimit(1).minimumScaleFactor(0.7)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 22)
                .frame(height: box.minY)
                .position(x: geo.size.width / 2, y: box.minY / 2)
                VStack(spacing: 0) {
                    Spacer().frame(height: box.maxY + 26)
                    Text(message)
                        .font(.body).foregroundStyle(.white.opacity(0.86))
                        .multilineTextAlignment(.center).frame(maxWidth: 310)
                        .fixedSize(horizontal: false, vertical: true)
                        .contentTransition(.opacity)
                    Spacer()
                    options
                    Spacer().frame(height: max(26, geo.safeAreaInsets.bottom + 10))
                }
                .padding(.horizontal, 22)
            }
            .frame(width: geo.size.width, height: height)
            .offset(y: -geo.safeAreaInsets.top)
            .animation(reduce ? .easeOut(duration: 0.18) : .settle, value: state)
            .animation(.easeOut(duration: 0.18), value: invalid)
        }
        .background(.black)
        .environment(\.colorScheme, .dark)
        .foregroundStyle(.white)
        .buttonStyle(Press())
        .sensoryFeedback(.selection, trigger: state) { _, next in next == .connecting }
        .task(id: phase) { await requestCamera() }
    }

    @ViewBuilder private var options: some View {
        if connecting {
            Button("Cancel pairing") {
                remote.disconnect()
                state = .requesting
                Task { await requestCamera() }
            }.font(.headline).frame(height: 54)
        } else {
            VStack(spacing: 10) {
                if state == .denied {
                    Button {
                        if let settings = URL(string: UIApplication.openSettingsURLString) { openURL(settings) }
                    } label: { Text("Open Settings").actionPill() }
                } else if state == .unavailable || state == .connecting {
                    Button {
                        invalid = false
                        remote.problem = ""
                        state = .requesting
                        Task { await requestCamera() }
                    } label: { Text("Try again").actionPill() }
                }
                Button {
                    state = .requesting
                    manual()
                } label: {
                    Text("Enter code manually").font(.headline)
                        .padding(.horizontal, 24).frame(height: 54).crystal(Capsule())
                }
            }
        }
    }

    private func viewfinder(side: CGFloat) -> some View {
        let shape = RoundedRectangle(cornerRadius: connecting ? 54 : 38, style: .continuous)
        return ZStack {
            shape.strokeBorder(.white.opacity(0.24), lineWidth: 1)
            ForEach(0..<4) { corner in
                ScanCorner()
                    .stroke(.white, style: StrokeStyle(lineWidth: 4, lineCap: .round))
                    .rotationEffect(.degrees(Double(corner) * 90))
                    .shadow(color: .black.opacity(0.24), radius: 3)
                    .opacity(connecting ? 0 : 1)
            }
            if connecting {
                Image("LunarGlass").resizable().frame(width: 108, height: 108)
                Image(systemName: "link").font(.system(size: 34, weight: .medium))
                    .symbolEffect(.pulse, isActive: !reduce)
            } else if state == .requesting {
                ProgressView().controlSize(.large).tint(.white)
            } else if state != .scanning {
                Image(systemName: "camera.fill").font(.system(size: 34))
                    .frame(width: 84, height: 84).crystal(Circle())
            }
        }
        .frame(width: side, height: side)
        .accessibilityHidden(true)
    }
}

private struct ScanCorner: Shape {
    func path(in rect: CGRect) -> Path {
        var path = Path()
        path.move(to: CGPoint(x: 0, y: 56))
        path.addLine(to: CGPoint(x: 0, y: 42))
        path.addCurve(to: CGPoint(x: 42, y: 0), control1: CGPoint(x: 0, y: 12), control2: CGPoint(x: 12, y: 0))
        path.addLine(to: CGPoint(x: 56, y: 0))
        return path
    }
}

private struct Scanner: UIViewControllerRepresentable {
    let box: CGRect
    let result: (String?) -> Void

    func makeUIViewController(context: Context) -> Camera {
        let camera = Camera()
        camera.result = result
        camera.box = box
        return camera
    }

    func updateUIViewController(_ controller: Camera, context: Context) {
        controller.box = box
        controller.result = result
    }

    static func dismantleUIViewController(_ controller: Camera, coordinator: ()) { controller.stop() }

    final class Camera: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
        private let session = AVCaptureSession()
        private let queue = DispatchQueue(label: "com.eviq.camera")
        private lazy var preview = AVCaptureVideoPreviewLayer(session: session)
        var result: ((String?) -> Void)?
        var box = CGRect.zero

        override func viewDidLoad() {
            super.viewDidLoad()
            preview.videoGravity = .resizeAspectFill
            view.layer.addSublayer(preview)
            queue.async { [weak self, session] in
                let output = AVCaptureMetadataOutput()
                guard let device = AVCaptureDevice.default(for: .video),
                      let input = try? AVCaptureDeviceInput(device: device),
                      session.canAddInput(input) else {
                    DispatchQueue.main.async { self?.result?(nil) }
                    return
                }
                session.addInput(input)
                guard session.canAddOutput(output) else {
                    DispatchQueue.main.async { self?.result?(nil) }
                    return
                }
                session.addOutput(output)
                guard output.availableMetadataObjectTypes.contains(.qr) else {
                    DispatchQueue.main.async { self?.result?(nil) }
                    return
                }
                output.setMetadataObjectsDelegate(self, queue: .main)
                output.metadataObjectTypes = [.qr]
                session.startRunning()
                if !session.isRunning { DispatchQueue.main.async { self?.result?(nil) } }
            }
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            preview.frame = view.bounds
        }

        func stop() {
            result = nil
            queue.async { [session] in session.stopRunning() }
        }

        func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject],
                            from connection: AVCaptureConnection) {
            for object in objects {
                guard let code = preview.transformedMetadataObject(for: object) as? AVMetadataMachineReadableCodeObject,
                      box.contains(CGPoint(x: code.bounds.midX, y: code.bounds.midY)),
                      let text = code.stringValue else { continue }
                result?(text)
            }
        }
    }
}
