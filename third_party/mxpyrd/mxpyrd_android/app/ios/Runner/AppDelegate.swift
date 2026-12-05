import Flutter
import Mxpyrdcore
import Network
import UIKit

/// Bridges Flutter <-> Go core (Mxpyrdcore.xcframework from gomobile) and
/// decodes the video with VideoToolbox into a Flutter texture.
/// NOTE: written on Linux and not compiled yet; build on a Mac with Xcode.
@main
@objc class AppDelegate: FlutterAppDelegate {
  private var events: FlutterEventSink?
  private var session: MxpyrdcoreSession?
  private var decoder: VideoDecoder?
  private var textureId: Int64 = -1
  private var registry: FlutterTextureRegistry?
  private let pathMonitor = NWPathMonitor()
  private var cellular = false

  override func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
    let controller = window?.rootViewController as! FlutterViewController
    registry = controller.engine!.textureRegistry
    pathMonitor.pathUpdateHandler = { [weak self] p in self?.cellular = p.usesInterfaceType(.cellular) && !p.usesInterfaceType(.wifi) }
    pathMonitor.start(queue: DispatchQueue.global(qos: .utility))

    FlutterEventChannel(name: "mxpyrd/events", binaryMessenger: controller.binaryMessenger).setStreamHandler(self)
    FlutterMethodChannel(name: "mxpyrd/core", binaryMessenger: controller.binaryMessenger).setMethodCallHandler { [weak self] call, result in
      self?.handle(call, result)
    }
    GeneratedPluginRegistrant.register(with: self)
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    let a = call.arguments as? [String: Any] ?? [:]
    func i(_ k: String) -> Int { (a[k] as? NSNumber)?.intValue ?? 0 }
    let s = session
    switch call.method {
    case "version": result(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? MxpyrdcoreVersion)
    case "deviceName": result(UIDevice.current.name)
    case "isCellular": result(cellular)
    case "peerKind":
      var err: NSError?
      let k = MxpyrdcoreParsePeerKind(a["peer"] as? String ?? "", &err)
      result(err == nil ? k : "")
    case "parseShare": result(MxpyrdcoreParseShareText(a["t"] as? String ?? ""))
    case "keepScreenOn": UIApplication.shared.isIdleTimerDisabled = (a["on"] as? Bool) ?? false; result(nil)
    case "connect": result(connect(peer: a["peer"] as? String ?? "", password: a["password"] as? String ?? "", a))
    case "close": closeSession(); result(nil)
    case "stats": result(s?.statsText() ?? "")
    case "mouseMove": s?.mouseMove(i("x"), ny: i("y")); result(nil)
    case "button": s?.mouseButton(i("b"), down: (a["down"] as? Bool) ?? false, nx: i("x"), ny: i("y")); result(nil)
    case "click": s?.click(i("b"), nx: i("x"), ny: i("y")); result(nil)
    case "wheel": s?.wheel(i("d")); result(nil)
    case "key": s?.key(i("vk"), down: (a["down"] as? Bool) ?? false); result(nil)
    case "combo": s?.combo(a["vks"] as? String ?? ""); result(nil)
    case "typeText":
      let t = a["t"] as? String ?? ""
      DispatchQueue.global().async { s?.typeText(t) }
      result(nil)
    case "clipboard": s?.sendClipboard(a["t"] as? String ?? ""); result(nil)
    case "sas": s?.sendSAS(); result(nil)
    case "lock": s?.lockScreen(); result(nil)
    case "quality": s?.setQuality(i("q")); result(nil)
    case "monitor": s?.selectMonitor(i("i")); result(nil)
    case "requestKey": decoder?.reset(); s?.requestKey(); result(nil)
    default: result(FlutterMethodNotImplemented)
    }
  }

  private func emit(_ type: String, _ data: [String: Any]) {
    DispatchQueue.main.async { [weak self] in
      var d = data
      d["type"] = type
      self?.events?(d)
    }
  }

  private func connect(peer: String, password: String, _ a: [String: Any]) -> Int64 {
    closeSession()
    guard let registry = registry else { return -1 }
    let dec = VideoDecoder(registry: registry) { [weak self] in self?.session?.requestKey() }
    dec.log = { [weak self] m in self?.emit("log", ["message": m]) }
    decoder = dec
    textureId = registry.register(dec)
    dec.textureId = textureId

    let o = MxpyrdcoreNewOptions()!
    o.mode = a["mode"] as? String ?? "auto"
    o.server = a["server"] as? String ?? ""
    o.token = a["token"] as? String ?? ""
    o.serverKey = a["serverKey"] as? String ?? ""
    o.stun = a["stun"] as? String ?? ""
    o.punchTimeout = (a["punchTimeout"] as? NSNumber)?.intValue ?? 0
    o.codec = a["codec"] as? String ?? "auto"
    o.h265 = (a["h265"] as? Bool ?? true) && VideoDecoder.hasHEVC
    o.noUDP = a["noUDP"] as? Bool ?? false
    o.maxKbps = (a["maxKbps"] as? NSNumber)?.intValue ?? 0
    o.maxWidth = (a["maxWidth"] as? NSNumber)?.intValue ?? 0
    o.fps = (a["fps"] as? NSNumber)?.intValue ?? 30
    o.deviceName = a["deviceName"] as? String ?? "iPhone"

    let l = Listener(owner: self, decoder: dec)
    let s = MxpyrdcoreNewSession(l)!
    session = s
    s.connect(peer, password: password, opts: o)
    return textureId
  }

  private func closeSession() {
    session?.close()
    session = nil
    decoder?.invalidate()
    decoder = nil
    if textureId >= 0 { registry?.unregisterTexture(textureId) }
    textureId = -1
  }

  /// Receives callbacks from Go (any thread).
  final class Listener: NSObject, MxpyrdcoreListenerProtocol {
    weak var owner: AppDelegate?
    let decoder: VideoDecoder
    init(owner: AppDelegate, decoder: VideoDecoder) { self.owner = owner; self.decoder = decoder }
    func onState(_ state: Int, message: String?) { owner?.emit("state", ["state": state, "message": message ?? ""]) }
    func onScreen(_ width: Int, height: Int, monitors: Int) { owner?.emit("screen", ["width": width, "height": height, "monitors": monitors]) }
    func onVideoFormat(_ codec: Int, width: Int, height: Int) {
      decoder.configure(codec: codec, width: width, height: height)
      owner?.emit("format", ["codec": codec, "width": width, "height": height])
    }
    func onVideo(_ data: Data?, key: Bool) { if let d = data { decoder.push(d, key: key) } }
    func onCursor(_ nx: Int, ny: Int, shape: Int) { owner?.emit("cursor", ["x": nx, "y": ny, "shape": shape]) }
    func onClipboard(_ text: String?) { owner?.emit("clipboard", ["text": text ?? ""]) }
    func onLog(_ message: String?) { owner?.emit("log", ["message": message ?? ""]) }
  }
}

extension AppDelegate: FlutterStreamHandler {
  func onListen(withArguments arguments: Any?, eventSink: @escaping FlutterEventSink) -> FlutterError? { events = eventSink; return nil }
  func onCancel(withArguments arguments: Any?) -> FlutterError? { events = nil; return nil }
}
