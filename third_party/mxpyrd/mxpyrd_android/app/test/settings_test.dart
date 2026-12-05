import "package:flutter/material.dart";
import "package:flutter_test/flutter_test.dart";
import "package:mxpyrd_mobile/settings.dart";
import "package:shared_preferences/shared_preferences.dart";

Future<void> openSettings(WidgetTester t) async {
  final s = await Settings.load();
  await t.pumpWidget(
    MaterialApp(
      home: Builder(
        builder: (c) => Scaffold(
          body: TextButton(
            onPressed: () => Navigator.of(c).push(
              MaterialPageRoute(builder: (_) => SettingsPage(settings: s)),
            ),
            child: const Text("open"),
          ),
        ),
      ),
    ),
  );
  await t.tap(find.text("open"));
  await t.pumpAndSettle();
}

void main() {
  setUp(() => SharedPreferences.setMockInitialValues({}));

  testWidgets("保存按钮：保存后重新打开仍有内容", (t) async {
    await openSettings(t);
    await t.enterText(find.widgetWithText(TextField, "服务器地址"), "1.2.3.4:21116");
    await t.tap(find.text("保存"));
    await t.pumpAndSettle();
    expect(find.text("open"), findsOneWidget);
    expect((await Settings.load()).server, "1.2.3.4:21116");
    for (var i = 0; i < 3; i++) {
      await openSettings(t);
      expect(find.text("1.2.3.4:21116"), findsOneWidget);
      final nav = t.state<NavigatorState>(find.byType(Navigator));
      await nav.maybePop();
      await t.pumpAndSettle();
      expect((await Settings.load()).server, "1.2.3.4:21116");
    }
  });

  test("移动网络码率", () {
    final s = Settings()..maxKbps = 4000;
    s.maxKbpsCellular = 15000;
    expect(s.cellularKbps(true), 15000);
    expect(s.cellularKbps(false), 4000);
    s.maxKbpsCellular = 0;
    expect(s.cellularKbps(true), 4000);
    s.maxKbpsCellular = -1;
    expect(s.cellularKbps(true), 0);
  });

  testWidgets("返回键也会保存", (t) async {
    await openSettings(t);
    await t.enterText(
      find.widgetWithText(TextField, "服务器地址"),
      "relay.example.com:21116",
    );
    await t.state<NavigatorState>(find.byType(Navigator)).maybePop();
    await t.pumpAndSettle();
    expect(find.text("open"), findsOneWidget);
    expect((await Settings.load()).server, "relay.example.com:21116");
  });
}
