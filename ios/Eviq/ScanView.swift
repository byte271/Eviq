import AVFoundation
import SwiftUI

/// The camera viewfinder that reads the pairing code. Frames never leave the phone and are
/// dropped as soon as they are read.
struct ScanView: UIViewRepresentable {
    let found: @MainActor (Pairing) -> Void

    static var available: Bool {
        AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back) != nil
            && [.authorized, .notDetermined].contains(AVCaptureDevice.authorizationStatus(for: .video))
    }

    func makeUIView(context: Context) -> CameraView {
        let view = CameraView()
        view.start { pairing in Task { @MainActor in found(pairing) } }
        return view
    }

    func updateUIView(_ view: CameraView, context: Context) {}

    static func dismantleUIView(_ view: CameraView, coordinator: ()) { view.reader.stop() }
}

final class CameraView: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
    let reader = FrameReader()

    func start(_ found: @escaping @Sendable (Pairing) -> Void) {
        guard let preview = layer as? AVCaptureVideoPreviewLayer else { return }
        preview.videoGravity = .resizeAspectFill
        preview.session = reader.session
        reader.start(found)
    }
}

/// Reads the luma plane of each frame on a private queue until a code decodes.
final class FrameReader: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
    let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "com.eusophic.eviq.scan")
    private var found: (@Sendable (Pairing) -> Void)?
    private var done = false

    func start(_ found: @escaping @Sendable (Pairing) -> Void) {
        queue.async { [self] in
            self.found = found
            guard let camera = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back),
                  let input = try? AVCaptureDeviceInput(device: camera) else { return }
            session.beginConfiguration()
            if session.canSetSessionPreset(.hd1280x720) { session.sessionPreset = .hd1280x720 }
            if session.canAddInput(input) { session.addInput(input) }
            let output = AVCaptureVideoDataOutput()
            output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarFullRange]
            output.alwaysDiscardsLateVideoFrames = true
            output.setSampleBufferDelegate(self, queue: queue)
            if session.canAddOutput(output) { session.addOutput(output) }
            session.commitConfiguration()
            session.startRunning()
        }
    }

    func stop() {
        queue.async { [self] in session.stopRunning() }
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard !done, let buffer = CMSampleBufferGetImageBuffer(sample) else { return }
        CVPixelBufferLockBaseAddress(buffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddressOfPlane(buffer, 0) else { return }
        let width = CVPixelBufferGetWidthOfPlane(buffer, 0), height = CVPixelBufferGetHeightOfPlane(buffer, 0)
        let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0)
        let src = base.assumingMemoryBound(to: UInt8.self)
        var pixels = [UInt8](repeating: 0, count: width * height)
        pixels.withUnsafeMutableBufferPointer { dst in
            for y in 0..<height { (dst.baseAddress! + y * width).update(from: src + y * stride, count: width) }
        }
        guard let pairing = PairCode.read(Gray(width: width, height: height, pixels: pixels)) else { return }
        done = true
        session.stopRunning()
        found?(pairing)
    }
}

extension Pairing {
    /// The same link `eviq serve --lan` prints, so scanned and pasted pairings take one path.
    var link: String {
        var c = URLComponents()
        c.scheme = "eviq"
        c.host = "pair"
        c.queryItems = [.init(name: "v", value: "1"), .init(name: "h", value: host), .init(name: "p", value: String(port)),
                        .init(name: "f", value: fingerprint), .init(name: "t", value: token)]
        return c.string ?? ""
    }
}
