// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink NAPI 使用示例（ArkTS）。实际工程需在 module 的 build-profile 里配置
// native 库 libsglink_napi.so，并通过 import 引入 napi 模块。
import sglink from 'libsglink_napi.so';

@Entry
@Component
struct Index {
  @State log: string = '';

  aboutToAppear() {
    const version = sglink.getVersion();
    const device = sglink.createDevice();
    this.log += `version=${version}\ndevice=${device.deviceIdHex}\n`;
  }

  connectToPc() {
    const id = sglink.linkOpen('192.168.1.10', 19222);
    if (id <= 0) {
      this.log += 'linkOpen failed\n';
      return;
    }
    const rc = sglink.linkHandshake(id, 1, '00112233445566778899aabbccddeeff', 'harmony-phone');
    this.log += `handshake rc=${rc}\n`;
    if (rc === 0) {
      sglink.linkSendBattery(id, 80, true);
      sglink.linkSendClipboard(id, 'clipboard from HarmonyOS');
      sglink.linkSendNotification(id, 'harmony', 'SgLink', 'hello from ArkTS');
      const item = sglink.linkPoll(id, getContext().filesDir);
      this.log += `poll=${item ?? 'null'}\n`;
    }
  }

  aboutToDisappear() {
    // 关闭链路：id 需保存到成员变量（此处示例省略）
  }

  build() {
    Column({ space: 12 }) {
      Text('SgLink 鸿蒙互联').fontSize(22)
      Button('连接 PC').onClick(() => this.connectToPc())
      Text(this.log).fontSize(12)
    }.padding(16)
  }
}
