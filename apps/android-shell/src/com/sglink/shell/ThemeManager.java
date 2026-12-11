// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.Configuration;

/** 主题管理：浅色 / 深色 / 跟随系统（默认浅色）。 */
final class ThemeManager {
    static final int MODE_LIGHT = 0;
    static final int MODE_DARK = 1;
    static final int MODE_SYSTEM = 2;

    private static final String PREFS = "sglink_theme";
    private static final String KEY_MODE = "mode";
    private static int sMode = MODE_LIGHT;

    private ThemeManager() {}

    static void load(Context context) {
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        sMode = prefs.getInt(KEY_MODE, MODE_LIGHT);
    }

    static void save(Context context, int mode) {
        sMode = mode;
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .edit()
                .putInt(KEY_MODE, mode)
                .apply();
    }

    static int mode() {
        return sMode;
    }

    /** 当前是否使用深色。 */
    static boolean isDark(Context context) {
        if (sMode == MODE_DARK) return true;
        if (sMode == MODE_LIGHT) return false;
        return (context.getResources().getConfiguration().uiMode
                & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
    }

    static String label(int mode) {
        if (mode == MODE_LIGHT) return "浅色";
        if (mode == MODE_DARK) return "深色";
        return "跟随系统";
    }
}
