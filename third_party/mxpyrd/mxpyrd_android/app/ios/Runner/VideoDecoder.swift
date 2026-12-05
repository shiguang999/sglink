import CoreMedia
import CoreVideo
import Flutter
import Foundation
import VideoToolbox

/// Hardware H.264 / HEVC decoding with VideoToolbox into a FlutterTexture.
/// Annex-B access units from the Go core are converted to length-prefixed
/// (AVCC / HVCC) samples; the newest decoded CVPixelBuffer is handed to
/// Flutter on copyPixelBuffer.
/// NOTE: written on Linux and not compiled yet; build on a Mac with Xcode.
final class VideoDecoder: NSObject, FlutterTexture {
  static var hasHEVC: Bool { VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC) }

  weak var registry: FlutterTextureRegistry?
  var textureId: Int64 = -1
  private let needKey: () -> Void
  var log: (String) -> Void = { _ in }
  private let queue = DispatchQueue(label: "mxpyrd.decoder")
  private var codec = 1
  private var width = 0
  private var height = 0
  private var dirty = true
  private var waitKey = true
  private var format: CMVideoFormatDescription?
  private var session: VTDecompressionSession?
  private let lock = NSLock()
  private var latest: CVPixelBuffer?
  private var pending = 0

  init(registry: FlutterTextureRegistry, needKey: @escaping () -> Void) {
    self.registry = registry
    self.needKey = needKey
  }

  func configure(codec: Int, width: Int, height: Int) {
    queue.async {
      self.codec = codec
      self.width = width
      self.height = height
      self.dirty = true
    }
  }

  func reset() { queue.async { self.dirty = true } }

  func invalidate() {
    queue.sync {
      if let s = session { VTDecompressionSessionInvalidate(s) }
      session = nil
    }
  }

  func push(_ data: Data, key: Bool) {
    lock.lock()
    pending += 1
    let backlog = pending
    lock.unlock()
    queue.async {
      self.lock.lock(); self.pending -= 1; self.lock.unlock()
      if backlog > 30 { self.dirty = true; self.log("解码跟不上（积压 30 帧），丢弃并请求关键帧"); self.needKey(); return }
      self.decode(data, key: key)
    }
  }

  // MARK: FlutterTexture

  func copyPixelBuffer() -> Unmanaged<CVPixelBuffer>? {
    lock.lock()
    defer { lock.unlock() }
    guard let b = latest else { return nil }
    return Unmanaged.passRetained(b)
  }

  // MARK: decoding

  private func decode(_ data: Data, key: Bool) {
    let nals = Self.splitNals(data)
    if dirty || session == nil {
      guard key else { waitKey = true; return }
      guard createSession(nals) else { needKey(); return }
      dirty = false
      waitKey = false
    }
    if waitKey {
      guard key else { return }
      waitKey = false
    }
    // Length-prefixed sample of the picture NALs (parameter sets dropped).
    var sample = Data()
    for n in nals {
      let t = nalType(n)
      if codec == 2 ? (32...34).contains(t) : (t == 7 || t == 8) { continue }
      var len = UInt32(n.count).bigEndian
      sample.append(Data(bytes: &len, count: 4))
      sample.append(n)
    }
    guard !sample.isEmpty, let fmt = format, let s = session else { return }

    var block: CMBlockBuffer?
    let count = sample.count
    guard CMBlockBufferCreateWithMemoryBlock(allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: count,
                                             blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0,
                                             dataLength: count, flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block) == noErr,
      let bb = block else { return }
    let copied = sample.withUnsafeBytes { raw in
      CMBlockBufferReplaceDataBytes(with: raw.baseAddress!, blockBuffer: bb, offsetIntoDestination: 0, dataLength: count)
    }
    guard copied == noErr else { return }
    var sb: CMSampleBuffer?
    var size = count
    guard CMSampleBufferCreateReady(allocator: kCFAllocatorDefault, dataBuffer: bb, formatDescription: fmt, sampleCount: 1,
                                    sampleTimingEntryCount: 0, sampleTimingArray: nil, sampleSizeEntryCount: 1,
                                    sampleSizeArray: &size, sampleBufferOut: &sb) == noErr, let sbuf = sb else { return }
    let st = VTDecompressionSessionDecodeFrame(s, sampleBuffer: sbuf, flags: [._1xRealTimePlayback], infoFlagsOut: nil) { [weak self] status, _, image, _, _ in
      guard let self = self else { return }
      if status != noErr || image == nil {
        self.queue.async { self.waitKey = true; self.dirty = status == kVTInvalidSessionErr }
        self.needKey()
        return
      }
      self.lock.lock()
      self.latest = image
      self.lock.unlock()
      if let r = self.registry { r.textureFrameAvailable(self.textureId) }
    }
    if st == kVTInvalidSessionErr { dirty = true; needKey() }
  }

  private func nalType(_ n: Data) -> Int {
    guard let h = n.first else { return -1 }
    return codec == 2 ? Int((h >> 1) & 0x3f) : Int(h & 0x1f)
  }

  private func createSession(_ nals: [Data]) -> Bool {
    if let s = session { VTDecompressionSessionInvalidate(s) }
    session = nil
    format = nil
    var fmt: CMFormatDescription?
    var status: OSStatus
    if codec == 2 {
      let vps = nals.first { nalType($0) == 32 }, sps = nals.first { nalType($0) == 33 }, pps = nals.first { nalType($0) == 34 }
      guard let v = vps, let s = sps, let p = pps else { return false }
      status = withPointers([v, s, p]) { ptrs, sizes in
        CMVideoFormatDescriptionCreateFromHEVCParameterSets(allocator: kCFAllocatorDefault, parameterSetCount: 3, parameterSetPointers: ptrs,
                                                            parameterSetSizes: sizes, nalUnitHeaderLength: 4, extensions: nil, formatDescriptionOut: &fmt)
      }
    } else {
      let sps = nals.first { nalType($0) == 7 }, pps = nals.first { nalType($0) == 8 }
      guard let s = sps, let p = pps else { return false }
      status = withPointers([s, p]) { ptrs, sizes in
        CMVideoFormatDescriptionCreateFromH264ParameterSets(allocator: kCFAllocatorDefault, parameterSetCount: 2, parameterSetPointers: ptrs,
                                                            parameterSetSizes: sizes, nalUnitHeaderLength: 4, formatDescriptionOut: &fmt)
      }
    }
    guard status == noErr, let f = fmt else { return false }
    format = f
    let attrs: [CFString: Any] = [
      kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_32BGRA,
      kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: Any],
      kCVPixelBufferMetalCompatibilityKey: true,
    ]
    let spec: [CFString: Any] = [kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: true]
    var s: VTDecompressionSession?
    let st = VTDecompressionSessionCreate(allocator: kCFAllocatorDefault, formatDescription: f, decoderSpecification: spec as CFDictionary,
                                          imageBufferAttributes: attrs as CFDictionary, outputCallback: nil, decompressionSessionOut: &s)
    guard st == noErr, let sess = s else { return false }
    VTSessionSetProperty(sess, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
    log("视频解码器：VideoToolbox（\(codec == 2 ? "H.265" : "H.264") \(width)x\(height)，系统硬件解码）")
    session = sess
    return true
  }

  private func withPointers(_ list: [Data], _ body: (UnsafePointer<UnsafePointer<UInt8>>, UnsafePointer<Int>) -> OSStatus) -> OSStatus {
    let bufs = list.map { d -> UnsafeMutablePointer<UInt8> in
      let p = UnsafeMutablePointer<UInt8>.allocate(capacity: d.count)
      d.copyBytes(to: p, count: d.count)
      return p
    }
    defer { bufs.forEach { $0.deallocate() } }
    let ptrs = bufs.map { UnsafePointer($0) }
    let sizes = list.map { $0.count }
    return ptrs.withUnsafeBufferPointer { pp in sizes.withUnsafeBufferPointer { sp in body(pp.baseAddress!, sp.baseAddress!) } }
  }

  /// Splits Annex-B into NAL payloads (start codes removed).
  static func splitNals(_ d: Data) -> [Data] {
    let b = [UInt8](d)
    var out: [Data] = []
    var start = -1
    var i = 0
    while i + 3 <= b.count {
      if b[i] == 0 && b[i + 1] == 0 && (b[i + 2] == 1 || (i + 4 <= b.count && b[i + 2] == 0 && b[i + 3] == 1)) {
        let sc = b[i + 2] == 1 ? 3 : 4
        if start >= 0 && i > start { out.append(Data(b[start..<i])) }
        i += sc
        start = i
        continue
      }
      i += 1
    }
    if start >= 0 && start < b.count { out.append(Data(b[start...])) }
    return out
  }
}
