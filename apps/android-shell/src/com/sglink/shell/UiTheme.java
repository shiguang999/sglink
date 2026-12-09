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

/** SgLink 设计规范（对应 docs/design/mockups/04-android-home）：深色底 + 蓝色主色。 */
final class UiTheme {
    static final int CANVAS = Color.parseColor("#0B1220");
    static final int CARD = Color.parseColor("#1E293B");
    static final int CARD_SOFT = Color.parseColor("#0F172A");
    static final int ACCENT = Color.parseColor("#2563EB");
    static final int TEXT = Color.parseColor("#F8FAFC");
    static final int MUTED = Color.parseColor("#94A3B8");
    static final int FAINT = Color.parseColor("#64748B");
    static final int SUCCESS = Color.parseColor("#22C55E");
    static final int WARN = Color.parseColor("#F59E0B");

    private UiTheme() {}

    static int dp(Context context, int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }

    static GradientDrawable rounded(Context context, int color, int radiusDp) {
        GradientDrawable drawable = new GradientDrawable();
        drawable.setColor(color);
        drawable.setCornerRadius(dp(context, radiusDp));
        return drawable;
    }

    static GradientDrawable roundedStroke(Context context, int color, int strokeColor, int radiusDp) {
        GradientDrawable drawable = rounded(context, color, radiusDp);
        drawable.setStroke(dp(context, 1), strokeColor);
        return drawable;
    }

    static TextView text(Context context, String value, int sizeSp, int color, boolean bold) {
        TextView view = new TextView(context);
        view.setText(value);
        view.setTextSize(sizeSp);
        view.setTextColor(color);
        if (bold) view.setTypeface(Typeface.DEFAULT_BOLD);
        return view;
    }

    /** 卡片：圆角 + 内边距 + 可选点击。 */
    static LinearLayout card(Context context, int backgroundColor, int paddingDp, int radiusDp) {
        LinearLayout layout = new LinearLayout(context);
        layout.setOrientation(LinearLayout.VERTICAL);
        layout.setBackground(rounded(context, backgroundColor, radiusDp));
        int padding = dp(context, paddingDp);
        layout.setPadding(padding, padding, padding, padding);
        return layout;
    }

    /** 主按钮（蓝色）。 */
    static TextView primaryButton(Context context, String label, View.OnClickListener listener) {
        TextView view = text(context, label, 14, Color.WHITE, true);
        view.setGravity(Gravity.CENTER);
        view.setBackground(rounded(context, ACCENT, 12));
        int padV = dp(context, 12);
        view.setPadding(0, padV, 0, padV);
        view.setClickable(true);
        view.setOnClickListener(listener);
        return view;
    }

    /** 宫格动作块。 */
    static LinearLayout actionTile(Context context, String title, String subtitle, View.OnClickListener listener) {
        LinearLayout tile = card(context, CARD, 14, 16);
        tile.setClickable(true);
        tile.setOnClickListener(listener);
        tile.addView(text(context, title, 15, TEXT, true));
        TextView hint = text(context, subtitle, 11, FAINT, false);
        hint.setPadding(0, dp(context, 4), 0, 0);
        tile.addView(hint);
        return tile;
    }
}
