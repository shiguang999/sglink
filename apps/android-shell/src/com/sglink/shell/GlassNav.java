// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.content.Context;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;

/** 苹果风格玻璃底部导航：半透明渐变 + 高光描边 + 圆角胶囊。 */
final class GlassNav extends LinearLayout {
    interface Listener {
        void onTabSelected(int index);
    }

    private final TextView[] items;
    private int current = 0;
    private Listener listener;
    private final boolean dark;

    GlassNav(Context context, String[] labels) {
        super(context);
        this.dark = ThemeManager.isDark(context);
        setOrientation(HORIZONTAL);
        setGravity(Gravity.CENTER_VERTICAL);
        int pad = UiTheme.dp(context, 6);
        setPadding(pad, pad, pad, pad);
        setBackground(glass(context));
        setElevation(UiTheme.dp(context, 8));
        items = new TextView[labels.length];
        for (int index = 0; index < labels.length; index++) {
            TextView item = UiTheme.text(context, labels[index], 13.5f, UiTheme.MUTED, false);
            item.setGravity(Gravity.CENTER);
            final int slot = index;
            item.setOnClickListener(v -> select(slot));
            LayoutParams params = new LayoutParams(0, UiTheme.dp(context, 46), 1f);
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
            items[slot].setTextColor(picked ? Color.WHITE
                    : (dark ? UiTheme.D_NAV_IDLE : UiTheme.L_NAV_IDLE));
            items[slot].setTypeface(null, picked ? Typeface.BOLD : Typeface.NORMAL);
            if (picked) {
                GradientDrawable pill = new GradientDrawable(
                        GradientDrawable.Orientation.TOP_BOTTOM,
                        new int[] {0xFF3B82F6, 0xFF2563EB});
                pill.setCornerRadius(UiTheme.dp(getContext(), 22));
                items[slot].setBackground(pill);
            } else {
                items[slot].setBackground(null);
            }
        }
        if (listener != null) listener.onTabSelected(index);
    }

    int currentIndex() {
        return current;
    }

    /** 玻璃质感：深色用暗色半透、浅色用白色半透；外层高光描边。 */
    private GradientDrawable glass(Context context) {
        int top = dark ? 0x66FFFFFF : 0xB3FFFFFF;
        int bottom = dark ? 0x2BFFFFFF : 0x8AFFFFFF;
        GradientDrawable drawable = new GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM, new int[] {top, bottom});
        drawable.setCornerRadius(UiTheme.dp(context, 28));
        drawable.setStroke(UiTheme.dp(context, 1), dark ? 0x33FFFFFF : 0x66FFFFFF);
        return drawable;
    }
}
