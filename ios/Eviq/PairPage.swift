import SwiftUI
import AVFoundation

struct PairPage: View {
    @Bindable var remote: Remote
    @State private var manual = false
    @State private var camera = false
    @State private var host = ""
    @State private var code = ""
    @FocusState private var field: Field?
    @State private var hover = false
    @Environment(\.accessibilityReduceMotion) private var reduce
    private enum Field { case address, digits }

    private var valid: Bool { Pairing.privateHost(host) && code.count == 8 }

    private func connect() {
        guard valid, !remote.waiting else { return }
        field = nil
        remote.connect(Pairing(host: host, pin: "", token: "", code: code))
    }

    private func scan() async {
        remote.problem = ""
        if await AVCaptureDevice.requestAccess(for: .video), AVCaptureDevice.default(for: .video) != nil {
            withAnimation(.settle) { camera = true }
        } else {
            remote.problem = "Allow camera access in Settings or enter a code."
        }
    }

    private func back() {
        field = nil
        remote.disconnect()
        remote.problem = ""
        withAnimation(.settle) {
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
                if manual, field != nil {
                    Button {
                        field = field == .address ? .digits : nil
                    } label: {
                        Text(field == .address ? "Next" : "Done").font(.headline)
                            .padding(.horizontal, 18).frame(height: 45).crystal(Capsule())
                    }
                    .transition(.opacity)
                } else if !camera {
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
                            manualFields.transition(.blurReplace)
                        } else if camera {
                            Scanner { result in
                                withAnimation(.settle) { camera = false }
                                guard let link = Pairing.scan(result) else {
                                    remote.problem = "Scan the QR code in Eviq Remote settings."
                                    return
                                }
                                remote.connect(link)
                            }
                            .aspectRatio(1, contentMode: .fit)
                            .clipShape(RoundedRectangle(cornerRadius: 36))
                            .overlay(Image(systemName: "viewfinder").font(.system(size: 118, weight: .ultraLight)).foregroundStyle(.white))
                            Text("Scan the code on your computer").font(.headline)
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
                        if !remote.problem.isEmpty {
                            Text(remote.problem).foregroundStyle(.red).font(.callout).transition(.blurReplace)
                        }
                        Spacer(minLength: 0)
                        if !camera {
                            VStack(spacing: 14) {
                                if !manual {
                                    Text("Use the same Wi-Fi or connect both devices to Tailscale for access away from home.")
                                        .font(.footnote).foregroundStyle(.secondary).padding(.bottom, 6)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                                if remote.waiting {
                                    Button { remote.disconnect() } label: {
                                        HStack { ProgressView(); Text("Cancel pairing") }.frame(height: 58)
                                    }
                                } else if manual {
                                    Button(action: connect) { Text("Pair").actionPill() }
                                        .opacity(valid ? 1 : 0.35).disabled(!valid)
                                } else {
                                    Button { Task { await scan() } } label: {
                                        Label("Scan QR code", systemImage: "qrcode.viewfinder").actionPill()
                                    }
                                    Button {
                                        remote.problem = ""
                                        withAnimation(.settle) { manual = true }
                                    } label: { Text("Enter code manually").font(.headline).frame(height: 44) }
                                }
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
            Sky().opacity(0.22).ignoresSafeArea(.keyboard)
        }
        .buttonStyle(Press())
        .animation(.settle, value: remote.waiting)
        .animation(.settle, value: remote.problem)
        .gesture(DragGesture(minimumDistance: 32).onEnded { drag in
            if drag.startLocation.x < 35 && drag.translation.width > 70 { back() }
        })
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

    private var manualFields: some View {
        VStack(spacing: 20) {
            Text("Enter pairing code").font(.largeTitle.weight(.semibold)).tracking(-1)
                .minimumScaleFactor(0.72).lineLimit(1)
            Text("Use the address and eight digits in Remote settings.").font(.callout).foregroundStyle(.secondary)
            TextField("Computer IP address", text: $host)
            .keyboardType(.numbersAndPunctuation).focused($field, equals: .address)
                .font(.title3.monospacedDigit()).frame(height: 54)
                .crystal(RoundedRectangle(cornerRadius: 18))
                .onChange(of: host) { _, value in
                    let normalized = value.replacingOccurrences(of: ",", with: ".")
                    host = String(normalized.filter { $0 == "." || ($0.isASCII && $0.isNumber) }.prefix(15))
                }
            ZStack {
                HStack(spacing: 5) {
                    ForEach(0..<8) { i in
                        if i == 4 { Color.clear.frame(width: 4, height: 1) }
                        let digit = Array(code).indices.contains(i) ? String(Array(code)[i]) : ""
                        Text(digit).font(.title2.weight(.semibold).monospacedDigit())
                            .contentTransition(.numericText()).frame(maxWidth: .infinity, minHeight: 52)
                            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
                            .overlay(RoundedRectangle(cornerRadius: 12).stroke(.primary.opacity(field == .digits && code.count == i ? 0.7 : 0.10)))
                            .scaleEffect(!reduce && code.count == i + 1 && field == .digits ? 1.055 : 1)
                    }
                }.accessibilityHidden(true)
                TextField("Pairing code", text: $code)
                    .keyboardType(.numberPad).textContentType(.oneTimeCode)
                    .focused($field, equals: .digits).foregroundStyle(.clear).tint(.clear).opacity(0.011).frame(height: 52)
                    .onChange(of: code) { _, value in
                        code = String(value.filter { $0.isASCII && $0.isNumber }.prefix(8))
                    }
            }.contentShape(Rectangle()).onTapGesture { field = .digits }
                .sensoryFeedback(.selection, trigger: code.count)
                .animation(.snappy(duration: 0.21), value: code)
            if !host.isEmpty && field != .address && !Pairing.privateHost(host) {
                Text("Enter a Wi-Fi or Tailscale IPv4 address.").font(.footnote)
            }
        }
        .disabled(remote.waiting)
        .onAppear { field = .address }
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
        .background { Sky() }
        .task(id: success) {
            guard success else { return }
            withAnimation(.spring(duration: 0.56, bounce: 0.38)) { ripple = true }
        }
    }
}

private struct Scanner: UIViewControllerRepresentable {
    let result: (String) -> Void
    func makeUIViewController(context: Context) -> Camera {
        let camera = Camera()
        camera.result = result
        return camera
    }
    func updateUIViewController(_ controller: Camera, context: Context) {}
    static func dismantleUIViewController(_ controller: Camera, coordinator: ()) { controller.stop() }

    final class Camera: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
        private let session = AVCaptureSession()
        private let queue = DispatchQueue(label: "com.eviq.camera")
        private lazy var preview = AVCaptureVideoPreviewLayer(session: session)
        var result: ((String) -> Void)?

        override func viewDidLoad() {
            super.viewDidLoad()
            let output = AVCaptureMetadataOutput()
            guard let device = AVCaptureDevice.default(for: .video),
                  let input = try? AVCaptureDeviceInput(device: device),
                  session.canAddInput(input), session.canAddOutput(output) else {
                DispatchQueue.main.async { [weak self] in self?.result?("") }
                return
            }
            session.addInput(input)
            session.addOutput(output)
            output.setMetadataObjectsDelegate(self, queue: .main)
            output.metadataObjectTypes = [.qr]
            preview.videoGravity = .resizeAspectFill
            view.layer.addSublayer(preview)
            queue.async { [session] in session.startRunning() }
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            preview.frame = view.bounds
        }

        func stop() {
            result = nil
            queue.async { [session] in session.stopRunning() }
        }

        func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection) {
            guard let text = (objects.first as? AVMetadataMachineReadableCodeObject)?.stringValue else { return }
            result?(text)
            stop()
        }
    }
}
