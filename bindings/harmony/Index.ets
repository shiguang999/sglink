// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink 鸿蒙互联页面：调用 NAPI 模块（libsglink_napi.so）与 PC 建立链路。
import sglink from 'libsglink_napi.so';

@Entry
@Component
struct Index {
  @State log: string = '';
  @State connected: boolean = false;
  private linkId: number = -1;

  aboutToAppear(): void {
    const version: string = sglink.getVersion();
    const device: string = sglink.createDevice().deviceIdHex;
    this.log += `version=${version}\n`;
    this.log += `device=${device}\n`;
  }

  connect(): void {
    this.linkId = sglink.linkOpen('192.168.1.10', 19222);
    if (this.linkId <= 0) {
      this.log += 'linkOpen failed\n';
      return;
    }
    const rc: number = sglink.linkHandshake(this.linkId, 1,
      '00112233445566778899aabbccddeeff', 'harmony-phone');
    this.log += `handshake rc=${rc}\n`;
    if (rc !== 0) {
      return;
    }
    this.connected = true;
    sglink.linkSendBattery(this.linkId, 80, true);
    sglink.linkSendClipboard(this.linkId, 'clipboard from HarmonyOS');
    sglink.linkSendNotification(this.linkId, 'harmony', 'SgLink', 'hello from ArkTS');
    this.pollOnce();
  }

  pollOnce(): void {
    if (this.linkId <= 0) {
      return;
    }
    const item: string = sglink.linkPoll(this.linkId, getContext().filesDir);
    if (item.length > 0) {
      this.log += `poll=${item}\n`;
    }
  }

  disconnect(): void {
    if (this.linkId > 0) {
      sglink.linkClose(this.linkId);
      this.linkId = -1;
      this.connected = false;
      this.log += 'disconnected\n';
    }
  }

  aboutToDisappear(): void {
    this.disconnect();
  }

  build() {
    Column({ space: 12 }) {
      Text('SgLink 鸿蒙互联').fontSize(22)
      Button(this.connected ? '已连接' : '连接 PC').onClick(() => this.connect())
      Button('收取事件').onClick(() => this.pollOnce()).enabled(this.connected)
      Button('断开').onClick(() => this.disconnect()).enabled(this.connected)
      Scroll() {
        Text(this.log).fontSize(12).width('100%')
      }.layoutWeight(1)
    }.padding(16).width('100%').height('100%')
  }
}
