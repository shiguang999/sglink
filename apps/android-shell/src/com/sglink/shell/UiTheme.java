// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.content.Context;
import android.graphics.Color;
import android.graphics.drawable.GradientDrawable;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;

/** 主题化配色与常用控件（浅色 / 深色两套）。 */
final class UiTheme {
    // 浅色
    private static final int L_CANVAS = 0xFFF6F8FC;
    private static final int L_CARD = 0xFFFFFFFF;
    private static final int L_CARD_SOFT = 0xFFF1F5F9;
    private static final int L_TEXT = 0xFF0F172A;
    private static final int L_MUTED = 0xFF64748B;
    private static final int L_FAINT = 0xFF94A3B8;
    private static final int L_BORDER = 0xFFE2E8F0;
    // 深色
    private static final int D_CANVAS = 0xFF0B1220;
    private static final int D_CARD = 0xFF1E293B;
    private static final int D_CARD_SOFT = 0xFF0F172A;
    private static final int D_TEXT = 0xFFF1F5F9;
    private static final int D_MUTED = 0xFF94A3B8;
    private static final int D_FAINT = 0xFF64748B;
    private static final int D_BORDER = 0xFF334155;

    static final int L_NAV_IDLE = 0xFF64748B;
    static final int D_NAV_IDLE = 0xFF94A3B8;

    static final int ACCENT = 0xFF2563EB;
    static final int SUCCESS = 0xFF16A34A;
    static final int WARN = 0xFFD97706;
    static final int DANGER = 0xFFDC2626;

    static int CANVAS = L_CANVAS;
    static int CARD = L_CARD;
    static int CARD_SOFT = L_CARD_SOFT;
    static int TEXT = L_TEXT;
    static int MUTED = L_MUTED;
    static int FAINT = L_FAINT;
    static int BORDER = L_BORDER;

    private UiTheme() {}

    /** 按当前主题刷新调色板（Activity 重建时调用）。 */
    static void apply(Context context) {
        boolean dark = ThemeManager.isDark(context);
        CANVAS = dark ? D_CANVAS : L_CANVAS;
        CARD = dark ? D_CARD : L_CARD;
        CARD_SOFT = dark ? D_CARD_SOFT : L_CARD_SOFT;
        TEXT = dark ? D_TEXT : L_TEXT;
        MUTED = dark ? D_MUTED : L_MUTED;
        FAINT = dark ? D_FAINT : L_FAINT;
        BORDER = dark ? D_BORDER : L_BORDER;
    }

    static int dp(Context context, float value) {
        return Math.round(TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP, value, context.getResources().getDisplayMetrics()));
    }

    static GradientDrawable rounded(Context context, int color, float radiusDp) {
        GradientDrawable drawable = new GradientDrawable();
        drawable.setColor(color);
        drawable.setCornerRadius(dp(context, radiusDp));
        return drawable;
    }

    static GradientDrawable roundedStroke(Context context, int color, int strokeColor, float radiusDp) {
        GradientDrawable drawable = rounded(context, color, radiusDp);
        drawable.setStroke(dp(context, 1), strokeColor);
        return drawable;
    }

    static TextView text(Context context, String value, float sizeSp, int color, boolean bold) {
        TextView view = new TextView(context);
        view.setText(value);
        view.setTextSize(sizeSp);
        view.setTextColor(color);
        if (bold) view.setTypeface(null, android.graphics.Typeface.BOLD);
        return view;
    }

    static LinearLayout card(Context context, int color, float radiusDp, float paddingDp) {
        LinearLayout layout = new LinearLayout(context);
        layout.setOrientation(LinearLayout.VERTICAL);
        layout.setBackground(rounded(context, color, radiusDp));
        int pad = dp(context, paddingDp);
        layout.setPadding(pad, pad, pad, pad);
        return layout;
    }

    static TextView primaryButton(Context context, String label, View.OnClickListener listener) {
        TextView view = text(context, label, 15, Color.WHITE, true);
        view.setGravity(Gravity.CENTER);
        view.setBackground(rounded(context, ACCENT, 14));
        view.setPadding(0, dp(context, 14), 0, dp(context, 14));
        view.setOnClickListener(listener);
        return view;
    }

    static TextView secondaryButton(Context context, String label, View.OnClickListener listener) {
        TextView view = text(context, label, 15, ACCENT, true);
        view.setGravity(Gravity.CENTER);
        view.setBackground(roundedStroke(context, CARD, BORDER, 14));
        view.setPadding(0, dp(context, 14), 0, dp(context, 14));
        view.setOnClickListener(listener);
        return view;
    }

    static LinearLayout actionTile(Context context, String title, String subtitle, View.OnClickListener listener) {
        LinearLayout tile = new LinearLayout(context);
        tile.setOrientation(LinearLayout.VERTICAL);
        tile.setBackground(rounded(context, CARD_SOFT, 16));
        int pad = dp(context, 14);
        tile.setPadding(pad, pad, pad, pad);
        tile.addView(text(context, title, 15, TEXT, true));
        TextView sub = text(context, subtitle, 11.5f, FAINT, false);
        sub.setPadding(0, dp(context, 4), 0, 0);
        tile.addView(sub);
        tile.setOnClickListener(listener);
        return tile;
    }
}
