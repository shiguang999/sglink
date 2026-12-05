// Thin wrapper over the native plugin (Kotlin on Android, Swift on iOS),
// which in turn drives the Go core (mxpyrdcore) and the hardware decoder.
import 'dart:async';

import 'package:flutter/services.dart';

const _m = MethodChannel('mxpyrd/core');
const _e = EventChannel('mxpyrd/events');

class CoreState {
  static const connecting = 1;
  static const waitAccept = 2;
  static const connected = 3;
  static const closed = 4;
}

/// One event from the native side.
class CoreEvent {
  CoreEvent(this.type, this.data);
  final String type; // state, screen, format, cursor, clipboard, log, host, hostId, hostClient
  final Map data;
}

class Core {
  Core._();
  static final Core instance = Core._();

  Stream<CoreEvent>? _events;
  Stream<CoreEvent> get events => _events ??= _e.receiveBroadcastStream().map(
    (e) => CoreEvent((e as Map)['type'] as String, e),
  );

  /// Crash report left by the previous run (and cleared), or ''.
  Future<String> lastCrash() async {
    try {
      return (await _m.invokeMethod<String>('lastCrash')) ?? '';
    } catch (_) {
      return '';
    }
  }

  Future<String> version() async =>
      (await _m.invokeMethod<String>('version')) ?? '';

  /// Returns the Flutter texture id the video is drawn into.
  Future<int> connect(
    String peer,
    String password,
    Map<String, Object?> options,
  ) async {
    final id = await _m.invokeMethod<int>('connect', {
      'peer': peer,
      'password': password,
      ...options,
    });
    return id ?? -1;
  }

  Future<String> deviceName() async =>
      (await _m.invokeMethod<String>('deviceName')) ?? '手机';
  Future<bool> isCellular() async =>
      (await _m.invokeMethod<bool>('isCellular')) ?? false;

  /// Peer and password from a pasted desktop share block, or null.
  Future<List<String>?> parseShare(String text) async {
    final r = (await _m.invokeMethod<String>('parseShare', {'t': text})) ?? '';
    if (r.isEmpty) return null;
    final i = r.indexOf('\n');
    return [r.substring(0, i), r.substring(i + 1)];
  }

  Future<void> close() => _m.invokeMethod('close');
  Future<void> orientation(int m) => _m.invokeMethod('orientation', {'m': m});
  Future<String> stats() async =>
      (await _m.invokeMethod<String>('stats')) ?? '';
  Future<String> peerKind(String peer) async =>
      (await _m.invokeMethod<String>('peerKind', {'peer': peer})) ?? '';

  void mouseMove(int nx, int ny) =>
      _m.invokeMethod('mouseMove', {'x': nx, 'y': ny});
  void button(int b, bool down, int nx, int ny) =>
      _m.invokeMethod('button', {'b': b, 'down': down, 'x': nx, 'y': ny});
  void click(int b, int nx, int ny) =>
      _m.invokeMethod('click', {'b': b, 'x': nx, 'y': ny});
  void wheel(int delta) => _m.invokeMethod('wheel', {'d': delta});
  void key(int vk, bool down) =>
      _m.invokeMethod('key', {'vk': vk, 'down': down});
  void combo(List<int> vks) => _m.invokeMethod('combo', {'vks': vks.join(',')});
  void typeText(String t) => _m.invokeMethod('typeText', {'t': t});
  void sendClipboard(String t) => _m.invokeMethod('clipboard', {'t': t});
  void sas() => _m.invokeMethod('sas');
  void lock() => _m.invokeMethod('lock');
  void quality(int level) => _m.invokeMethod('quality', {'q': level});
  void monitor(int index) => _m.invokeMethod('monitor', {'i': index});
  void requestKey() => _m.invokeMethod('requestKey');

  // --- v0.4.0: share this phone's screen ---------------------------------
  Future<void> hostStart(Map<String, Object?> options) =>
      _m.invokeMethod('hostStart', options);
  Future<void> hostStop() => _m.invokeMethod('hostStop');
  Future<Map> hostState() async =>
      (await _m.invokeMethod<Map>('hostState')) ?? {};
  void hostAllowControl(bool on) =>
      _m.invokeMethod('hostAllowControl', {'on': on});
  void hostKick() => _m.invokeMethod('hostKick');
  Future<bool> a11yEnabled() async =>
      (await _m.invokeMethod<bool>('a11yEnabled')) ?? false;
  Future<void> openA11y() => _m.invokeMethod('openA11y');
  Future<String> newDeviceKey() async =>
      (await _m.invokeMethod<String>('newDeviceKey')) ?? '';
  Future<String> newHostPassword() async =>
      (await _m.invokeMethod<String>('newHostPassword')) ?? '';
}

/// Windows virtual-key codes used by the special-key bar.
class VK {
  static const back = 0x08,
      tab = 0x09,
      enter = 0x0D,
      shift = 0x10,
      ctrl = 0x11,
      alt = 0x12;
  static const esc = 0x1B, pgUp = 0x21, pgDn = 0x22, end = 0x23, home = 0x24;
  static const left = 0x25, up = 0x26, right = 0x27, down = 0x28;
  static const prtsc = 0x2C, ins = 0x2D, del = 0x2E, win = 0x5B, f1 = 0x70;
}
