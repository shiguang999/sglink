// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink iOS 模拟器最小 App：启动即连 PC 监听端口，收发剪贴板/电量/通知。
import UIKit

final class AppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        let client = SgLinkClient()
        let device = client.createIdentity()
        NSLog("[SgLink] device=%@", device)

        let connected = client.connect(host: "127.0.0.1", port: 22600)
        NSLog("[SgLink] connect=%d", connected ? 1 : 0)
        guard connected else { return true }

        client.sendBattery(level: 66, charging: true)
        client.sendClipboard("clipboard from iOS simulator")
        client.sendNotification(app: "iOS", title: "SgLink", body: "hello from iOS app")

        DispatchQueue.global().async {
            for _ in 0..<10 {
                if let (kind, text) = client.poll() {
                    NSLog("[SgLink] event kind=%d text=%@", kind, text)
                }
                usleep(300_000)
            }
            client.disconnect()
            NSLog("[SgLink] done")
        }
        return true
    }
}

// 入口（main.swift 允许顶层代码，不能用 @main）
UIApplicationMain(CommandLine.argc, CommandLine.unsafeArgv, nil, NSStringFromClass(AppDelegate.self))
