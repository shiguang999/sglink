// v0.4.0: let a Windows computer view and control this phone.
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'core.dart';
import 'log.dart';
import 'settings.dart';

class HostState {
  static const stopped = 0, starting = 1, running = 2, error = 3;
}

class SharePage extends StatefulWidget {
  const SharePage({super.key, required this.settings});
  final Settings settings;
  @override
  State<SharePage> createState() => _SharePageState();
}

class _SharePageState extends State<SharePage> with WidgetsBindingObserver {
  static const _secure = FlutterSecureStorage();
  int state = HostState.stopped;
  String message = '未共享';
  String id = '';
  String password = '';
  String lan = '';
  String client = '';
  bool allowControl = true;
  bool a11y = false;
  bool showPwd = true; // eye button on 本机密码
  StreamSubscription<CoreEvent>? sub;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    sub = Core.instance.events.listen(_onEvent);
    _load();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    sub?.cancel();
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState s) {
    if (s == AppLifecycleState.resumed) _refresh();
  }

  Future<void> _load() async {
    final p = await SharedPreferences.getInstance();
    id = p.getString('host_id') ?? '';
    allowControl = p.getBool('host_allow_control') ?? true;
    password = await _secure.read(key: 'host_password') ?? '';
    if (password.isEmpty) {
      password = await Core.instance.newHostPassword();
      await _secure.write(key: 'host_password', value: password);
    }
    await _refresh();
  }

  Future<void> _refresh() async {
    final st = await Core.instance.hostState();
    final ok = await Core.instance.a11yEnabled();
    if (!mounted) return;
    setState(() {
      state = (st['state'] as int?) ?? HostState.stopped;
      message = (st['message'] as String?) ?? '';
      lan = (st['lan'] as String?) ?? '';
      client = (st['client'] as String?) ?? '';
      final sid = (st['id'] as String?) ?? '';
      if (sid.isNotEmpty) id = sid;
      a11y = ok;
    });
  }

  Future<void> _onEvent(CoreEvent e) async {
    switch (e.type) {
      case 'host':
        setState(() {
          state = e.data['state'] as int;
          message = e.data['message'] as String;
        });
        if (state == HostState.running || state == HostState.stopped) {
          _refresh();
        }
      case 'hostId':
        final nid = e.data['id'] as String;
        final p = await SharedPreferences.getInstance();
        await p.setString('host_id', nid);
        if (mounted) setState(() => id = nid);
      case 'hostClient':
        final c = e.data['connected'] == true;
        if (mounted) setState(() => client = c ? e.data['name'] as String : '');
    }
  }

  Future<String> _deviceKey() async {
    var k = await _secure.read(key: 'host_device_key') ?? '';
    if (k.isEmpty) {
      k = await Core.instance.newDeviceKey();
      await _secure.write(key: 'host_device_key', value: k);
    }
    return k;
  }

  Future<void> _start() async {
    final s = widget.settings;
    if (s.server.isNotEmpty && s.token.length < 16) {
      _toast('设置里的令牌至少 16 个字符，否则只能局域网连接');
    }
    if (!a11y && allowControl) {
      _toast('还没开启无障碍服务：电脑只能看，不能操作');
    }
    Log.instance.add('开始共享本机屏幕');
    await Core.instance.hostStart({
      'password': password,
      'server': s.server,
      'token': s.token.length >= 16 ? s.token : '',
      'serverKey': s.serverKey,
      'mode': s.mode,
      'stun': s.stun,
      'deviceKey': await _deviceKey(),
      'id': id,
      'allowControl': allowControl,
      'codec': s.codec == 'jpeg' ? 'jpeg' : 'auto',
      'lanPort': 0,
    });
    setState(() {
      state = HostState.starting;
      message = '请在弹出的窗口里允许录屏…';
    });
  }

  Future<void> _newPassword() async {
    final p = await Core.instance.newHostPassword();
    await _secure.write(key: 'host_password', value: p);
    setState(() => password = p);
    if (state == HostState.running) {
      _toast('新密码下次开始共享时生效');
    }
  }

  void _copy() {
    final lines = <String>[
      if (id.isNotEmpty) 'ID：${_fmt(id)}',
      if (id.isEmpty && lan.isNotEmpty) 'IP：$lan',
      '密码：$password',
    ];
    Clipboard.setData(ClipboardData(text: lines.join('\n')));
    _toast('已复制 ID 和密码');
  }

  String _fmt(String v) => v.length == 9
      ? '${v.substring(0, 3)} ${v.substring(3, 6)} ${v.substring(6)}'
      : v;

  void _toast(String t) =>
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(t)));

  @override
  Widget build(BuildContext context) {
    final running = state == HostState.running || state == HostState.starting;
    final big = Theme.of(context).textTheme.headlineSmall;
    return Scaffold(
      appBar: AppBar(title: const Text('让电脑控制本机')),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          Card(
            child: Padding(
              padding: const EdgeInsets.all(16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text('本机 ID'),
                  SelectableText(
                    id.isEmpty
                        ? (widget.settings.server.isEmpty
                              ? '未设置服务器（仅局域网）'
                              : '开始共享后分配')
                        : _fmt(id),
                    style: big,
                  ),
                  const SizedBox(height: 8),
                  const Text('密码'),
                  Row(
                    children: [
                      Expanded(
                        child: SelectableText(
                          showPwd || password.isEmpty ? password : '••••••••',
                          style: big,
                        ),
                      ),
                      IconButton(
                        icon: Icon(
                          showPwd ? Icons.visibility_off : Icons.visibility,
                        ),
                        tooltip: showPwd ? '隐藏密码' : '显示密码',
                        onPressed: () => setState(() => showPwd = !showPwd),
                      ),
                      IconButton(
                        icon: const Icon(Icons.refresh),
                        tooltip: '换一个密码',
                        onPressed: _newPassword,
                      ),
                      IconButton(
                        icon: const Icon(Icons.copy),
                        tooltip: '复制 ID 和密码',
                        onPressed: _copy,
                      ),
                    ],
                  ),
                  if (lan.isNotEmpty) Text('局域网地址：$lan'),
                ],
              ),
            ),
          ),
          const SizedBox(height: 8),
          ListTile(
            leading: Icon(
              running ? Icons.cast_connected : Icons.cast,
              color: state == HostState.error ? Colors.red : null,
            ),
            title: Text(message),
            subtitle: client.isNotEmpty ? Text('已连接：$client') : null,
          ),
          FilledButton(
            style: running
                ? FilledButton.styleFrom(backgroundColor: Colors.red)
                : null,
            onPressed: running ? () => Core.instance.hostStop() : _start,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Text(running ? '停止共享' : '开始共享'),
            ),
          ),
          if (client.isNotEmpty)
            TextButton(
              onPressed: () => Core.instance.hostKick(),
              child: const Text('断开对方'),
            ),
          const SizedBox(height: 16),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('允许对方操作'),
            subtitle: const Text('关闭后电脑只能看，不能点'),
            value: allowControl,
            onChanged: (v) async {
              setState(() => allowControl = v);
              final p = await SharedPreferences.getInstance();
              await p.setBool('host_allow_control', v);
              Core.instance.hostAllowControl(v);
            },
          ),
          ListTile(
            contentPadding: EdgeInsets.zero,
            leading: Icon(
              a11y ? Icons.check_circle : Icons.error_outline,
              color: a11y ? Colors.green : Colors.orange,
            ),
            title: Text(a11y ? '无障碍服务已开启' : '无障碍服务未开启'),
            subtitle: const Text('电脑操作手机需要它：在系统设置的「无障碍」里找到「墨雪飘影远程」并打开'),
            trailing: a11y
                ? null
                : TextButton(
                    onPressed: () => Core.instance.openA11y(),
                    child: const Text('去开启'),
                  ),
          ),
          const SizedBox(height: 8),
          const Text(
            '说明：每次开始共享，系统都会询问是否允许录屏，这是安卓的要求。'
            '电脑端：鼠标左键 = 手指点按 / 拖动，右键 = 返回，中键 = 主页，滚轮 = 上下滑动；'
            'Esc = 返回，Home = 主页，Win 键 = 最近任务；可在输入框里打英文、数字和符号（中文请在手机上输入）。'
            '部分应用（如银行、支付）禁止录屏，那一屏会是黑的。',
            style: TextStyle(color: Colors.grey),
          ),
        ],
      ),
    );
  }
}
