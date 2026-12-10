// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.content.Context;
import android.graphics.Color;
import android.graphics.drawable.GradientDrawable;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;

/** 玻璃拟态底部导航（4 Tab：远程 / 互联 / 聊天 / 我的）。 */
final class BottomNav extends LinearLayout {
    interface Listener {
        void onTabSelected(int index);
    }

    private final String[] labels;
    private final TextView[] items;
    private int current = 0;
    private Listener listener;

    BottomNav(Context context, String[] labels) {
        super(context);
        this.labels = labels;
        setOrientation(HORIZONTAL);
        setGravity(Gravity.CENTER_VERTICAL);
        int pad = UiTheme.dp(context, 6);
        setPadding(pad, pad, pad, pad);
        setBackground(glass(context));
        items = new TextView[labels.length];
        for (int index = 0; index < labels.length; index++) {
            TextView item = UiTheme.text(context, labels[index], 13, UiTheme.MUTED, false);
            item.setGravity(Gravity.CENTER);
            final int slot = index;
            item.setOnClickListener(v -> select(slot));
            LayoutParams params = new LayoutParams(0, UiTheme.dp(context, 48), 1f);
            params.setMargins(UiTheme.dp(context, 4), 0, UiTheme.dp(context, 4), 0);
            item.setLayoutParams(params);
            items[index] = item;
            addView(item);
        }
        select(0);
    }

    void setListener(Listener listener) {
        this.listener = listener;
    }

    void select(int index) {
        current = index;
        for (int slot = 0; slot < items.length; slot++) {
            boolean picked = slot == index;
            items[slot].setTextColor(picked ? Color.WHITE : UiTheme.MUTED);
            items[slot].setTypeface(null, picked ? android.graphics.Typeface.BOLD
                    : android.graphics.Typeface.NORMAL);
            items[slot].setBackground(picked
                    ? UiTheme.rounded(getContext(), UiTheme.ACCENT, 24)
                    : null);
        }
        if (listener != null) listener.onTabSelected(index);
    }

    int currentIndex() {
        return current;
    }

    /** 半透明渐变 + 高光描边；Android 12+ 可再叠加背景模糊。 */
    private static GradientDrawable glass(Context context) {
        GradientDrawable drawable = new GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                new int[] {0x33FFFFFF, 0x14FFFFFF});
        drawable.setCornerRadius(UiTheme.dp(context, 28));
        drawable.setStroke(UiTheme.dp(context, 1), 0x33FFFFFF);
        return drawable;
    }
}
