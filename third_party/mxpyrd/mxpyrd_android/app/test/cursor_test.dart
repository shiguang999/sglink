import "package:flutter/material.dart";
import "package:flutter_test/flutter_test.dart";
import "package:mxpyrd_mobile/remote.dart";

void main() {
  testWidgets("指针形状", (t) async {
    await t.pumpWidget(
      MaterialApp(
        home: Container(
          color: const Color(0xFF3A6EA5),
          child: const Center(
            child: RepaintBoundary(
              child: SizedBox(
                width: 120,
                height: 40,
                child: Row(
                  mainAxisAlignment: MainAxisAlignment.spaceEvenly,
                  children: [
                    RemoteCursor(shape: 0, trackpad: true),
                    RemoteCursor(shape: 4, trackpad: false),
                    RemoteCursor(shape: 3, trackpad: false),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
    await expectLater(
      find.byType(RepaintBoundary).last,
      matchesGoldenFile("goldens/cursor.png"),
    );
  });
}
