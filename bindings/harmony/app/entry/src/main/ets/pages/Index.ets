// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink 鸿蒙互联页面：调用 NAPI 模块（libsglink_napi.so）与 PC 建立链路。
import sglink from 'libsglink_napi.so';

@Entry
@Component
struct Index {
  @State log: string = '';
  private linkId: number = -1;

  aboutToAppear(): void {
    this.log += `version=${sglink.getVersion()}\n`;
    const device = sglink.createDevice();
    this.log += `device=${device.deviceIdHex}\n`;
  }

  connect(): void {
    this.linkId = sglink.linkOpen('192.168.1.10', 19222);
    if (this.linkId <= 0) {
      this.log += 'linkOpen failed\n';
      return;
    }
    const rc = sglink.linkHandshake(this.linkId, 1,
      '00112233445566778899aabbccddeeff', 'harmony-phone');
    this.log += `handshake rc=${rc}\n`;
    if (rc !== 0) return;
    sglink.linkSendBattery(this.linkId, 80, true);
    sglink.linkSendClipboard(this.linkId, 'clipboard from HarmonyOS');
    sglink.linkSendNotification(this.linkId, 'harmony', 'SgLink', 'hello from ArkTS');
    const item = sglink.linkPoll(this.linkId, getContext().filesDir);
    this.log += `poll=${item ?? 'null'}\n`;
  }

  disconnect(): void {
    if (this.linkId > 0) {
      sglink.linkClose(this.linkId);
      this.linkId = -1;
    }
  }

  aboutToDisappear(): void {
    this.disconnect();
  }

  build() {
    Column({ space: 12 }) {
      Text('SgLink 鸿蒙互联').fontSize(22)
      Button('连接 PC').onClick(() => this.connect())
      Button('断开').onClick(() => this.disconnect())
      Scroll() {
        Text(this.log).fontSize(12).width('100%')
      }.layoutWeight(1)
    }.padding(16).width('100%').height('100%')
  }
}
