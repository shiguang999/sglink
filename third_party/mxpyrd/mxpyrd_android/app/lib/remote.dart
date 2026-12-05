import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'core.dart';
import 'log.dart';
import 'settings.dart';

/// The remote desktop screen.
class RemotePage extends StatefulWidget {
  const RemotePage({
    super.key,
    required this.peer,
    required this.password,
    required this.settings,
  });
  final String peer;
  final String password;
  final Settings settings;
  @override
  State<RemotePage> createState() => _RemotePageState();
}

class _RemotePageState extends State<RemotePage> with WidgetsBindingObserver {
  final core = Core.instance;
  StreamSubscription<CoreEvent>? sub;
  int texture = -1;
  int state = CoreState.connecting;
  String status = '正在连接…';
  bool everConnected = false;
  bool hasVideo = false;
  Size video = const Size(16, 9);
  int monitors = 1;

  // View transform: image drawn at [offset] with [scale] relative to fit.
  double zoom = 1;
  Offset pan = Offset.zero;
  Size viewport = Size.zero;

  // Touch handling.
  late bool trackpad = widget.settings.trackpad;
  Offset cursor = const Offset(0.5, 0.5); // normalized remote position
  int _maxPointers = 0;
  DateTime _gestureStart = DateTime.now();
  double _moved = 0;
  double _startZoom = 1;
  Offset _lastFocal = Offset.zero;
  double _scrollAcc = 0;
  bool _dragging = false; // left button held (long-press drag)
  bool _lpPending =
      false; // trackpad long press waiting: release = right click, move = drag
  int cursorShape = 0; // session.CursorShape from the host
  late int orient =
      widget.settings.orientation; // see Settings.orientationNames

  // UI.
  bool barVisible = true;
  bool keysVisible = false;
  String stats = '';
  Timer? statsTimer;
  final Set<int> sticky = {};
  final kbFocus = FocusNode();
  static const _sentinel = '\u200b\u200b';
  final kb = TextEditingController(text: _sentinel);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky);
    WakelockLite.enable();
    WidgetsBinding.instance.addPostFrameCallback((_) => _setOrient(orient));
    sub = core.events.listen(_onEvent);
    kb.addListener(_onKb);
    _start();
  }

  Future<void> _start() async {
    final cellular = await core.isCellular();
    final name = await core.deviceName();
    Log.instance.add(
      '连接 ${widget.peer}（${cellular ? '移动网络' : 'Wi-Fi/有线'}，触控${trackpad ? '板' : '直接点击'}模式）',
    );
    final t = await core.connect(
      widget.peer,
      widget.password,
      widget.settings.coreOptions(cellular: cellular, deviceName: name),
    );
    if (mounted) setState(() => texture = t);
  }

  void _onEvent(CoreEvent e) {
    if (!mounted) return;
    final d = e.data;
    switch (e.type) {
      case 'state':
        final s = d['state'] as int;
        setState(() {
          state = s;
          status = d['message'] as String? ?? '';
        });
        if (s == CoreState.connected) {
          everConnected = true;
          Log.instance.add(status);
          statsTimer ??= Timer.periodic(const Duration(seconds: 1), (_) async {
            final t = await core.stats();
            if (mounted) setState(() => stats = t);
          });
        } else if (s == CoreState.closed) {
          Log.instance.add(everConnected ? '连接已断开：$status' : '连接失败：$status');
          _onClosed(status);
        }
        break;
      case 'format':
        Log.instance.add(
          '画面：${d['codec'] == 2 ? 'H.265' : 'H.264'} ${d['width']}x${d['height']}',
        );
        setState(() {
          video = Size(
            (d['width'] as int).toDouble(),
            (d['height'] as int).toDouble(),
          );
          hasVideo = true;
        });
        break;
      case 'screen':
        setState(() => monitors = d['monitors'] as int);
        break;
      case 'cursor':
        final nx = (d['x'] as int) / 65535.0, ny = (d['y'] as int) / 65535.0;
        setState(() {
          cursorShape = d['shape'] as int;
          // Direct mode follows the real remote pointer; trackpad mode keeps its own
          // position unless the remote pointer moved by itself (someone at the PC).
          if (!trackpad ||
              (!_dragging &&
                  (Offset(nx, ny) - cursor).distance > 0.02 &&
                  DateTime.now().difference(_lastLocalMove).inMilliseconds >
                      500)) {
            cursor = Offset(nx, ny);
          }
        });
        break;
      case 'clipboard':
        Clipboard.setData(ClipboardData(text: d['text'] as String));
        break;
    }
  }

  Future<void> _onClosed(String msg) async {
    statsTimer?.cancel();
    if (!mounted) return;
    await showDialog(
      context: context,
      builder: (c) => AlertDialog(
        title: Text(everConnected ? '连接已断开' : '连接失败'),
        content: Text(msg),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(c),
            child: const Text('确定'),
          ),
        ],
      ),
    );
    if (mounted) Navigator.of(context).pop(everConnected);
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState s) {
    if (s == AppLifecycleState.resumed) core.requestKey();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    sub?.cancel();
    statsTimer?.cancel();
    core.close();
    WakelockLite.disable();
    SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);
    if (Platform.isAndroid) {
      core.orientation(1);
    } else {
      SystemChrome.setPreferredOrientations(const []);
    }
    kb.dispose();
    kbFocus.dispose();
    super.dispose();
  }

  // ---- geometry ------------------------------------------------------------

  double get _fit =>
      math.min(viewport.width / video.width, viewport.height / video.height);
  Size get _drawn =>
      Size(video.width * _fit * zoom, video.height * _fit * zoom);

  /// Top-left of the image in viewport coordinates.
  Offset get _origin {
    final d = _drawn;
    final base = Offset(
      (viewport.width - d.width) / 2,
      (viewport.height - d.height) / 2,
    );
    return base + pan;
  }

  void _clampPan() {
    final d = _drawn;
    double cx(double over) => over <= 0 ? 0 : over / 2;
    final ox = cx(d.width - viewport.width),
        oy = cx(d.height - viewport.height);
    pan = Offset(pan.dx.clamp(-ox, ox), pan.dy.clamp(-oy, oy));
  }

  Offset _toRemote(Offset local) {
    final o = _origin, d = _drawn;
    return Offset(
      ((local.dx - o.dx) / d.width).clamp(0.0, 1.0),
      ((local.dy - o.dy) / d.height).clamp(0.0, 1.0),
    );
  }

  Offset _toLocal(Offset n) =>
      _origin + Offset(n.dx * _drawn.width, n.dy * _drawn.height);

  DateTime _lastLocalMove = DateTime(0);
  int _nx(Offset n) {
    _lastLocalMove = DateTime.now();
    return (n.dx * 65535).round();
  }

  int _ny(Offset n) => (n.dy * 65535).round();

  /// Keep the trackpad cursor visible while zoomed.
  void _follow() {
    final p = _toLocal(cursor);
    const m = 40.0;
    var dx = 0.0, dy = 0.0;
    if (p.dx < m) dx = m - p.dx;
    if (p.dx > viewport.width - m) dx = viewport.width - m - p.dx;
    if (p.dy < m) dy = m - p.dy;
    if (p.dy > viewport.height - m) dy = viewport.height - m - p.dy;
    if (dx != 0 || dy != 0) {
      pan += Offset(dx, dy);
      _clampPan();
    }
  }

  // ---- gestures ------------------------------------------------------------

  void _onTapUp(TapUpDetails d) {
    if (trackpad) {
      core.click(0, _nx(cursor), _ny(cursor));
    } else {
      cursor = _toRemote(d.localPosition);
      core.click(0, _nx(cursor), _ny(cursor));
    }
    _releaseSticky();
    setState(() {});
  }

  void _onLongPressStart(LongPressStartDetails d) {
    HapticFeedback.mediumImpact();
    _lpLast = Offset.zero;
    if (trackpad) {
      // Long press: release without moving = right click, move = left-button drag.
      _lpPending = true;
    } else {
      cursor = _toRemote(d.localPosition);
      core.click(1, _nx(cursor), _ny(cursor));
      setState(() {});
    }
  }

  void _onLongPressMove(LongPressMoveUpdateDetails d) {
    if (!trackpad) return;
    if (_lpPending && d.localOffsetFromOrigin.distance > 8) {
      _lpPending = false;
      _dragging = true;
      HapticFeedback.selectionClick();
      core.button(0, true, _nx(cursor), _ny(cursor));
    }
    if (!_dragging) return;
    setState(() {
      cursor = _moveCursor(cursor, d.localOffsetFromOrigin - _lpLast);
      _lpLast = d.localOffsetFromOrigin;
      _follow();
    });
    core.mouseMove(_nx(cursor), _ny(cursor));
  }

  Offset _lpLast = Offset.zero;

  void _onLongPressEnd(LongPressEndDetails d) {
    _lpLast = Offset.zero;
    if (_lpPending) {
      _lpPending = false;
      core.click(1, _nx(cursor), _ny(cursor));
      Log.instance.add("长按：右键单击");
    } else if (_dragging) {
      _dragging = false;
      core.button(0, false, _nx(cursor), _ny(cursor));
    }
  }

  Offset _moveCursor(Offset c, Offset delta) {
    final d = _drawn;
    // Slight acceleration for quick flicks.
    final speed = delta.distance > 12 ? 1.6 : 1.0;
    return Offset(
      (c.dx + delta.dx * speed / d.width).clamp(0.0, 1.0),
      (c.dy + delta.dy * speed / d.height).clamp(0.0, 1.0),
    );
  }

  void _onScaleStart(ScaleStartDetails d) {
    _gestureStart = DateTime.now();
    _moved = 0;
    _maxPointers = d.pointerCount;
    _startZoom = zoom;
    _lastFocal = d.localFocalPoint;
    _scrollAcc = 0;
    if (!trackpad && d.pointerCount == 1) {
      // Direct mode: one-finger drag = left-button drag on the remote.
      cursor = _toRemote(d.localFocalPoint);
      core.mouseMove(_nx(cursor), _ny(cursor));
    }
  }

  void _onScaleUpdate(ScaleUpdateDetails d) {
    _maxPointers = math.max(_maxPointers, d.pointerCount);
    final delta = d.localFocalPoint - _lastFocal;
    _lastFocal = d.localFocalPoint;
    _moved += delta.distance;

    if (d.pointerCount >= 2) {
      // Pinch zoom around the focal point, two-finger drag scrolls (or pans
      // the view while zoomed in direct mode).
      final newZoom = (_startZoom * d.scale).clamp(1.0, 5.0);
      if ((newZoom - zoom).abs() > 0.001) {
        final before = _toRemote(d.localFocalPoint);
        zoom = newZoom;
        final after = _toLocal(before);
        pan += d.localFocalPoint - after;
      }
      if ((d.scale - 1).abs() < 0.08) {
        if (!trackpad && zoom > 1.01) {
          pan += delta;
        } else {
          _scrollAcc += delta.dy;
          while (_scrollAcc.abs() >= 18) {
            final dir = _scrollAcc > 0 ? 1 : -1;
            core.wheel(120 * dir);
            _scrollAcc -= 18 * dir;
          }
        }
      }
      _clampPan();
      setState(() {});
      return;
    }

    if (trackpad) {
      setState(() {
        cursor = _moveCursor(cursor, delta);
        _follow();
      });
      core.mouseMove(_nx(cursor), _ny(cursor));
    } else {
      if (!_dragging && _moved > 8) {
        _dragging = true;
        core.button(0, true, _nx(cursor), _ny(cursor));
      }
      if (_dragging) {
        cursor = _toRemote(d.localFocalPoint);
        core.mouseMove(_nx(cursor), _ny(cursor));
      }
    }
  }

  void _onScaleEnd(ScaleEndDetails d) {
    final quick = DateTime.now().difference(_gestureStart).inMilliseconds < 250;
    if (_maxPointers == 2 && quick && _moved < 20) {
      core.click(1, _nx(cursor), _ny(cursor)); // two-finger tap = right click
      HapticFeedback.lightImpact();
    }
    if (!trackpad && _dragging) {
      _dragging = false;
      core.button(0, false, _nx(cursor), _ny(cursor));
    }
  }

  // ---- keyboard ------------------------------------------------------------

  void _toggleKeyboard() {
    setState(() => keysVisible = !keysVisible);
    if (keysVisible) {
      kbFocus.requestFocus();
      SystemChannels.textInput.invokeMethod('TextInput.show');
    } else {
      kbFocus.unfocus();
    }
  }

  void _onKb() {
    final v = kb.value;
    if (v.composing.isValid && !v.composing.isCollapsed)
      return; // IME still composing
    final t = v.text;
    if (t == _sentinel) return;
    if (t.length < _sentinel.length) {
      for (var i = 0; i < _sentinel.length - t.length; i++) {
        _tapKey(VK.back);
      }
    } else {
      final added = t.startsWith(_sentinel)
          ? t.substring(_sentinel.length)
          : t.replaceAll('\u200b', '');
      if (added.isNotEmpty) {
        if (sticky.isNotEmpty && added.length == 1) {
          core.typeText(added.toLowerCase());
          _releaseSticky();
        } else {
          core.typeText(added);
        }
      }
    }
    kb.value = const TextEditingValue(
      text: _sentinel,
      selection: TextSelection.collapsed(offset: _sentinel.length),
    );
  }

  void _tapKey(int vk) {
    core.key(vk, true);
    core.key(vk, false);
    _releaseSticky();
  }

  void _toggleSticky(int vk) {
    setState(() {
      if (sticky.remove(vk)) {
        core.key(vk, false);
      } else {
        sticky.add(vk);
        core.key(vk, true);
      }
    });
  }

  void _releaseSticky() {
    if (sticky.isEmpty) return;
    for (final vk in sticky) {
      core.key(vk, false);
    }
    setState(() => sticky.clear());
  }

  Widget _keyBar() {
    Widget k(String label, VoidCallback onTap, {bool on = false}) => Padding(
      padding: const EdgeInsets.symmetric(horizontal: 2),
      child: Material(
        color: on ? Colors.blue : Colors.white12,
        borderRadius: BorderRadius.circular(6),
        child: InkWell(
          borderRadius: BorderRadius.circular(6),
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            child: Text(label, style: const TextStyle(color: Colors.white)),
          ),
        ),
      ),
    );
    return Container(
      color: Colors.black87,
      height: 44,
      child: ListView(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.all(4),
        children: [
          k('Ctrl', () => _toggleSticky(VK.ctrl), on: sticky.contains(VK.ctrl)),
          k('Alt', () => _toggleSticky(VK.alt), on: sticky.contains(VK.alt)),
          k(
            'Shift',
            () => _toggleSticky(VK.shift),
            on: sticky.contains(VK.shift),
          ),
          k('Win', () => _toggleSticky(VK.win), on: sticky.contains(VK.win)),
          k('Esc', () => _tapKey(VK.esc)),
          k('Tab', () => _tapKey(VK.tab)),
          k('Enter', () => _tapKey(VK.enter)),
          k('⌫', () => _tapKey(VK.back)),
          k('Del', () => _tapKey(VK.del)),
          k('←', () => _tapKey(VK.left)),
          k('↑', () => _tapKey(VK.up)),
          k('↓', () => _tapKey(VK.down)),
          k('→', () => _tapKey(VK.right)),
          k('Home', () => _tapKey(VK.home)),
          k('End', () => _tapKey(VK.end)),
          k('PgUp', () => _tapKey(VK.pgUp)),
          k('PgDn', () => _tapKey(VK.pgDn)),
          for (var i = 0; i < 12; i++) k('F${i + 1}', () => _tapKey(VK.f1 + i)),
          k('Ctrl+Alt+Del', core.sas),
          k('复制', () => core.combo([VK.ctrl, 0x43])),
          k('粘贴', () => core.combo([VK.ctrl, 0x56])),
          k('全选', () => core.combo([VK.ctrl, 0x41])),
          k('撤销', () => core.combo([VK.ctrl, 0x5A])),
          k('Win+D', () => core.combo([VK.win, 0x44])),
          k('任务管理器', () => core.combo([VK.ctrl, VK.shift, VK.esc])),
        ],
      ),
    );
  }

  // ---- menu ----------------------------------------------------------------

  void _setOrient(int o) {
    setState(() => orient = o);
    if (Platform.isAndroid) {
      core.orientation(
        o,
      ); // native: 自动旋转 uses FULL_SENSOR, which ignores the lock
    } else {
      // iOS cannot override the user's rotation lock; 自动旋转 = 跟随系统 there.
      SystemChrome.setPreferredOrientations(switch (o) {
        2 => const [
          DeviceOrientation.landscapeLeft,
          DeviceOrientation.landscapeRight,
        ],
        3 => const [DeviceOrientation.portraitUp],
        _ => const <DeviceOrientation>[],
      });
    }
    Log.instance.add("屏幕方向：${Settings.orientationNames[o]}");
  }

  Future<void> _menu() async {
    final r = await showModalBottomSheet<String>(
      context: context,
      builder: (c) => SafeArea(
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (stats.isNotEmpty)
                ListTile(
                  dense: true,
                  title: Text(stats, style: const TextStyle(fontSize: 12)),
                ),
              ListTile(
                leading: Icon(trackpad ? Icons.touch_app : Icons.mouse),
                title: Text(trackpad ? '切换为：直接点击' : '切换为：触控板'),
                onTap: () => Navigator.pop(c, 'mode'),
              ),
              ListTile(
                leading: const Icon(Icons.screen_rotation),
                title: Text("屏幕方向：${Settings.orientationNames[orient]}（点击切换）"),
                onTap: () => Navigator.pop(c, "rotate"),
              ),
              ListTile(
                leading: const Icon(Icons.zoom_out_map),
                title: const Text('适应屏幕'),
                onTap: () => Navigator.pop(c, 'fit'),
              ),
              ListTile(
                leading: const Icon(Icons.high_quality),
                title: const Text('画质'),
                onTap: () => Navigator.pop(c, 'quality'),
              ),
              if (monitors > 1)
                ListTile(
                  leading: const Icon(Icons.monitor),
                  title: const Text('切换显示器'),
                  onTap: () => Navigator.pop(c, 'monitor'),
                ),
              ListTile(
                leading: const Icon(Icons.content_paste_go),
                title: const Text('把手机剪贴板发到电脑'),
                onTap: () => Navigator.pop(c, 'clip'),
              ),
              ListTile(
                leading: const Icon(Icons.keyboard),
                title: const Text('Ctrl+Alt+Del'),
                onTap: () => Navigator.pop(c, 'sas'),
              ),
              ListTile(
                leading: const Icon(Icons.lock),
                title: const Text('锁定电脑'),
                onTap: () => Navigator.pop(c, 'lock'),
              ),
              ListTile(
                leading: const Icon(Icons.article_outlined),
                title: const Text('日志'),
                onTap: () => Navigator.pop(c, 'log'),
              ),
              ListTile(
                leading: const Icon(Icons.link_off, color: Colors.red),
                title: const Text('断开', style: TextStyle(color: Colors.red)),
                onTap: () => Navigator.pop(c, 'quit'),
              ),
            ],
          ),
        ),
      ),
    );
    switch (r) {
      case 'mode':
        setState(() => trackpad = !trackpad);
        break;
      case 'fit':
        setState(() {
          zoom = 1;
          pan = Offset.zero;
        });
        break;
      case 'quality':
        if (!mounted) return;
        final q = await showDialog<int>(
          context: context,
          builder: (c) => SimpleDialog(
            title: const Text('画质'),
            children: [
              SimpleDialogOption(
                onPressed: () => Navigator.pop(c, 0),
                child: const Text('流畅'),
              ),
              SimpleDialogOption(
                onPressed: () => Navigator.pop(c, 1),
                child: const Text('均衡'),
              ),
              SimpleDialogOption(
                onPressed: () => Navigator.pop(c, 2),
                child: const Text('清晰'),
              ),
            ],
          ),
        );
        if (q != null) core.quality(q);
        break;
      case 'monitor':
        if (!mounted) return;
        final m = await showDialog<int>(
          context: context,
          builder: (c) => SimpleDialog(
            title: const Text('显示器'),
            children: [
              SimpleDialogOption(
                onPressed: () => Navigator.pop(c, -1),
                child: const Text('全部'),
              ),
              for (var i = 0; i < monitors; i++)
                SimpleDialogOption(
                  onPressed: () => Navigator.pop(c, i),
                  child: Text('显示器 ${i + 1}'),
                ),
            ],
          ),
        );
        if (m != null) core.monitor(m);
        break;
      case 'clip':
        final d = await Clipboard.getData('text/plain');
        if (d?.text != null && d!.text!.isNotEmpty) {
          core.sendClipboard(d.text!);
          if (mounted)
            ScaffoldMessenger.of(context)
                .showSnackBar(const SnackBar(content: Text('已发送到电脑剪贴板')));
        }
        break;
      case 'sas':
        core.sas();
        break;
      case 'lock':
        core.lock();
        break;
      case "rotate":
        _setOrient((orient + 1) % 4);
        break;
      case 'log':
        if (mounted)
          Navigator.of(context)
              .push(MaterialPageRoute(builder: (_) => const LogPage()));
        break;
      case 'quit':
        if (mounted) Navigator.of(context).pop(everConnected);
        break;
    }
  }

  Future<bool> _confirmQuit() async {
    final r = await showDialog<bool>(
      context: context,
      builder: (c) => AlertDialog(
        title: const Text('断开连接？'),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(c, false),
            child: const Text('取消'),
          ),
          TextButton(
            onPressed: () => Navigator.pop(c, true),
            child: const Text('断开'),
          ),
        ],
      ),
    );
    return r == true;
  }

  // ---- build ---------------------------------------------------------------

  @override
  Widget build(BuildContext context) {
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) async {
        if (didPop) return;
        if (keysVisible) {
          _toggleKeyboard();
          return;
        }
        if (await _confirmQuit() && mounted)
          Navigator.of(context).pop(everConnected);
      },
      child: Scaffold(
        backgroundColor: Colors.black,
        resizeToAvoidBottomInset: true,
        body: SafeArea(
          child: Column(
            children: [
              Expanded(
                child: LayoutBuilder(
                  builder: (context, box) {
                    if (box.biggest != viewport) {
                      // Rotation or keyboard: keep the zoomed picture in bounds.
                      viewport = box.biggest;
                      _clampPan();
                    }
                    final o = _origin, d = _drawn;
                    return Stack(
                      children: [
                        Positioned.fill(
                          child: GestureDetector(
                            behavior: HitTestBehavior.opaque,
                            onTapUp: _onTapUp,
                            onLongPressStart: _onLongPressStart,
                            onLongPressMoveUpdate: _onLongPressMove,
                            onLongPressEnd: _onLongPressEnd,
                            onScaleStart: _onScaleStart,
                            onScaleUpdate: _onScaleUpdate,
                            onScaleEnd: _onScaleEnd,
                            child: const ColoredBox(color: Colors.black),
                          ),
                        ),
                        if (texture >= 0 && hasVideo)
                          Positioned(
                            left: o.dx,
                            top: o.dy,
                            width: d.width,
                            height: d.height,
                            child: IgnorePointer(
                              child: Texture(
                                textureId: texture,
                                filterQuality: FilterQuality.medium,
                              ),
                            ),
                          ),
                        if (hasVideo && (trackpad || cursorShape != 5))
                          Positioned(
                            left:
                                _toLocal(cursor).dx -
                                RemoteCursor.hot(cursorShape, trackpad).dx,
                            top:
                                _toLocal(cursor).dy -
                                RemoteCursor.hot(cursorShape, trackpad).dy,
                            child: IgnorePointer(
                              child: RemoteCursor(
                                shape: cursorShape,
                                trackpad: trackpad,
                              ),
                            ),
                          ),
                        if (!hasVideo || state != CoreState.connected)
                          Center(
                            child: Column(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                if (state != CoreState.closed)
                                  const CircularProgressIndicator(),
                                const SizedBox(height: 12),
                                Text(
                                  state == CoreState.connected
                                      ? '正在接收画面…'
                                      : status,
                                  style: const TextStyle(color: Colors.white70),
                                  textAlign: TextAlign.center,
                                ),
                              ],
                            ),
                          ),
                        // Off-screen text field that receives the soft keyboard.
                        Positioned(
                          left: -1000,
                          top: 0,
                          width: 200,
                          child: TextField(
                            controller: kb,
                            focusNode: kbFocus,
                            autocorrect: false,
                            enableSuggestions: false,
                            keyboardType: TextInputType.text,
                            textInputAction: TextInputAction.newline,
                            maxLines: null,
                          ),
                        ),
                        if (barVisible)
                          Positioned(
                            right: 8,
                            top: 8,
                            child: Row(
                              children: [
                                _fab(
                                  Icons.keyboard,
                                  _toggleKeyboard,
                                  on: keysVisible,
                                ),
                                const SizedBox(width: 8),
                                _fab(Icons.more_horiz, _menu),
                              ],
                            ),
                          ),
                      ],
                    );
                  },
                ),
              ),
              if (keysVisible) _keyBar(),
            ],
          ),
        ),
      ),
    );
  }

  Widget _fab(IconData icon, VoidCallback onTap, {bool on = false}) => Material(
    color: on ? Colors.blue.withValues(alpha: 0.85) : Colors.black54,
    shape: const CircleBorder(),
    child: InkWell(
      customBorder: const CircleBorder(),
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.all(10),
        child: Icon(icon, color: Colors.white, size: 22),
      ),
    ),
  );
}

/// Keeps the screen on while a session is open (implemented natively).
class WakelockLite {
  static const _m = MethodChannel('mxpyrd/core');
  static void enable() => _m.invokeMethod('keepScreenOn', {'on': true});
  static void disable() => _m.invokeMethod('keepScreenOn', {'on': false});
}

/// Standard pointer drawn over the video (the host does not bake the cursor
/// into the picture). Tip/hotspot is at [hot]; shapes follow session.CursorShape:
/// 0 箭头 1 忙 2 手 3 十字 4 I 形 5 隐藏.
class RemoteCursor extends StatelessWidget {
  const RemoteCursor({super.key, required this.shape, required this.trackpad});
  final int shape;
  final bool trackpad;

  static int _kind(int shape, bool trackpad) {
    if (shape == 3) return 3;
    if (shape == 4) return 4;
    return 0; // arrow for arrow / wait / hand / hidden-in-trackpad
  }

  static Offset hot(int shape, bool trackpad) =>
      switch (_kind(shape, trackpad)) {
        3 => const Offset(10, 10),
        4 => const Offset(5, 10),
        _ => const Offset(1, 1),
      };

  @override
  Widget build(BuildContext context) {
    final k = _kind(shape, trackpad);
    return CustomPaint(
      size: k == 0 ? const Size(16, 24) : const Size(20, 20),
      painter: _CursorPainter(k),
    );
  }
}

class _CursorPainter extends CustomPainter {
  _CursorPainter(this.kind);
  final int kind;

  @override
  void paint(Canvas c, Size size) {
    final white = Paint()..color = Colors.white;
    final black = Paint()
      ..color = Colors.black
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.2
      ..strokeJoin = StrokeJoin.round;
    if (kind == 0) {
      // Windows arrow, tip at (1,1) pointing up-left.
      final p = Path()
        ..moveTo(1, 1)
        ..lineTo(1, 18)
        ..lineTo(5.2, 14.2)
        ..lineTo(8.2, 21)
        ..lineTo(10.8, 19.9)
        ..lineTo(7.9, 13.3)
        ..lineTo(13.5, 13.3)
        ..close();
      c.drawShadow(p, Colors.black, 2, false);
      c.drawPath(p, white);
      c.drawPath(p, black);
    } else {
      final w = Paint()
        ..color = Colors.white
        ..strokeWidth = 3.5
        ..strokeCap = StrokeCap.square;
      final b = Paint()
        ..color = Colors.black
        ..strokeWidth = 1.5;
      final lines = kind == 3
          ? const [
              [Offset(10, 1), Offset(10, 19)],
              [Offset(1, 10), Offset(19, 10)],
            ]
          : const [
              [Offset(5, 1), Offset(5, 19)],
              [Offset(2, 1), Offset(8, 1)],
              [Offset(2, 19), Offset(8, 19)],
            ];
      for (final l in lines) {
        c.drawLine(l[0], l[1], w);
      }
      for (final l in lines) {
        c.drawLine(l[0], l[1], b);
      }
    }
  }

  @override
  bool shouldRepaint(_CursorPainter old) => old.kind != kind;
}
