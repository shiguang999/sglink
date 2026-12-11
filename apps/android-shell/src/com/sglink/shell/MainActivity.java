// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.media.projection.MediaProjectionManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/**
 * SgLink Android：4 个底部 Tab（远程 / 互联 / 聊天 / 我的）。
 *
 * <p>要点：
 * - 状态栏 / 手势条与内容背景同色（edge-to-edge，按 insets 留白）
 * - 底部导航为苹果风格玻璃胶囊（半透明渐变 + 高光描边）
 * - 主题支持 浅色 / 深色 / 跟随系统（默认浅色）
 * - 「远程」只放本机 ID/密码与远程入口（+ 添加设备 → 连接远程设备页）
 * - 「互联」只放互联能力（通知/剪贴板/文件/相册/镜像）
 */
public class MainActivity extends Activity {
    private static final String TAG = "SgLinkShell";
    private static final int LINK_PORT = 19222;
    private static final int REQUEST_MEDIA_PROJECTION = 9001;

    private static final int TAB_REMOTE = 0;
    private static final int TAB_INTERCONNECT = 1;
    private static final int TAB_CHAT = 2;
    private static final int TAB_PROFILE = 3;

    private FrameLayout contentHost;
    private final LinearLayout[] panes = new LinearLayout[4];
    private GlassNav nav;
    private TextView statusView;
    private TextView eventOutput;
    private TextView chatOutput;
    private EditText chatInput;
    private final StringBuilder chatHistory = new StringBuilder();
    private final StringBuilder eventHistory = new StringBuilder();

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        ThemeManager.load(this);
        UiTheme.apply(this);
        super.onCreate(savedInstanceState);

        applyEdgeToEdge();

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(UiTheme.CANVAS);

        contentHost = new FrameLayout(this);
        root.addView(contentHost, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));

        nav = new GlassNav(this, new String[] {"远程", "互联", "聊天", "我的"});
        FrameLayout.LayoutParams navParams = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.WRAP_CONTENT);
        navParams.gravity = Gravity.BOTTOM;
        root.addView(nav, navParams);
        nav.setListener(index -> showTab(index));

        panes[TAB_REMOTE] = buildRemotePane();
        panes[TAB_INTERCONNECT] = buildInterconnectPane();
        panes[TAB_CHAT] = buildChatPane();
        panes[TAB_PROFILE] = buildProfilePane();
        for (LinearLayout pane : panes) {
            pane.setVisibility(View.GONE);
            contentHost.addView(pane, new FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        }

        applyInsets(root);
        LinkService.setSink(this::onLinkEvent);
        listenLocalClipboard();
        setContentView(root);
        nav.select(TAB_REMOTE);
        appendEvent("SgLink Android 已就绪 · 主题：" + ThemeManager.label(ThemeManager.mode()));

        Intent intent = getIntent();
        String autoRelay = intent != null ? intent.getStringExtra("relay") : null;
        String autoRoom = intent != null ? intent.getStringExtra("room") : null;
        boolean autoP2P = intent != null && "true".equals(intent.getStringExtra("p2p"));
        if (autoRelay != null && autoRoom != null) {
            appendEvent("自动连接：" + autoRelay + " / " + autoRoom);
            new Handler(Looper.getMainLooper()).postDelayed(() -> {
                if (autoP2P) {
                    runP2PWith();
                } else {
                    runRelayWith();
                }
            }, 800);
        }
    }

    // ---------------- 系统栏 / 主题 ----------------
    private void applyEdgeToEdge() {
        Window window = getWindow();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false);
        } else {
            window.setFlags(WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS);
        }
        // 状态栏与手势条透明，由根的 CANVAS 背景透出（保证同色）
        window.setStatusBarColor(android.graphics.Color.TRANSPARENT);
        window.setNavigationBarColor(android.graphics.Color.TRANSPARENT);
        window.setNavigationBarDividerColor(android.graphics.Color.TRANSPARENT);
        int flags = window.getDecorView().getSystemUiVisibility();
        if (ThemeManager.isDark(this)) {
            // 深色主题：状态栏图标用浅色（清除 LIGHT_STATUS_BAR）
            flags &= ~View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                flags &= ~View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            }
        } else {
            flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                flags |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            }
        }
        window.getDecorView().setSystemUiVisibility(flags);
    }

    private void applyInsets(View root) {
        root.setOnApplyWindowInsetsListener((view, insets) -> {
            int top;
            int bottom;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                android.graphics.Insets bars = insets.getInsets(
                        WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                top = bars.top;
                bottom = bars.bottom;
            } else {
                top = insets.getSystemWindowInsetTop();
                bottom = insets.getSystemWindowInsetBottom();
            }
            for (LinearLayout pane : panes) {
                if (pane != null) pane.setPadding(0, top, 0, 0);
            }
            FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) nav.getLayoutParams();
            params.bottomMargin = bottom + UiTheme.dp(this, 8);
            params.leftMargin = UiTheme.dp(this, 14);
            params.rightMargin = UiTheme.dp(this, 14);
            nav.setLayoutParams(params);
            return insets;
        });
        root.requestApplyInsets();
    }

    private void recreateForTheme() {
        Intent intent = getIntent();
        intent.putExtra("relay", (String) null);
        finish();
        overridePendingTransition(0, 0);
        startActivity(intent);
        overridePendingTransition(0, 0);
    }

    // ---------------- 页面切换 ----------------
    private void showTab(int index) {
        for (int slot = 0; slot < panes.length; slot++) {
            panes[slot].setVisibility(slot == index ? View.VISIBLE : View.GONE);
        }
        while (contentHost.getChildCount() > panes.length) {
            contentHost.removeViewAt(contentHost.getChildCount() - 1);
        }
    }

    private void pushPage(LinearLayout page) {
        for (LinearLayout pane : panes) pane.setVisibility(View.GONE);
        contentHost.addView(page, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
    }

    private void popPage() {
        if (contentHost.getChildCount() > panes.length) {
            contentHost.removeViewAt(contentHost.getChildCount() - 1);
        }
        nav.select(nav.currentIndex());
    }


    /**
     * 构造「大标题 + 可滚动内容」的页面：标题随内容一起滚动；
     * 当标题即将滚出屏幕时，顶部出现同色粘性标题（钉在状态栏下方）。
     */
    private LinearLayout buildStickyPage(String title, String subtitle, LinearLayout content) {
        LinearLayout page = column();

        // 粘性顶栏（初始隐藏，与背景同色，无分割线）
        LinearLayout stickyBar = new LinearLayout(this);
        stickyBar.setOrientation(LinearLayout.VERTICAL);
        stickyBar.setBackgroundColor(UiTheme.CANVAS);
        stickyBar.setPadding(UiTheme.dp(this, 20), UiTheme.dp(this, 8),
                UiTheme.dp(this, 20), UiTheme.dp(this, 8));
        stickyBar.addView(UiTheme.text(this, title, 19, UiTheme.TEXT, true));
        if (subtitle != null) {
            stickyBar.addView(UiTheme.text(this, subtitle, 11.5f, UiTheme.MUTED, false));
        }
        stickyBar.setVisibility(View.GONE);
        page.addView(stickyBar, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        // 可滚动内容（大标题放在内容里）
        LinearLayout inner = column();
        inner.setPadding(UiTheme.dp(this, 20), UiTheme.dp(this, 10),
                UiTheme.dp(this, 20), UiTheme.dp(this, 100));
        inner.addView(UiTheme.text(this, title, 28, UiTheme.TEXT, true));
        if (subtitle != null) {
            inner.addView(UiTheme.text(this, subtitle, 13, UiTheme.MUTED, false));
        }
        inner.addView(space(12));
        if (content != null) {
            inner.addView(content);
        }

        ScrollView scroll = new ScrollView(this);
        scroll.addView(inner);
        scroll.setOnScrollChangeListener((v, scrollX, scrollY, oldX, oldY) -> {
            // 大标题（28sp + 副标题）约 76dp，滚过一半即显示粘性标题
            int threshold = UiTheme.dp(this, 56);
            boolean show = scrollY > threshold;
            if (show != (stickyBar.getVisibility() == View.VISIBLE)) {
                stickyBar.setVisibility(show ? View.VISIBLE : View.GONE);
            }
        });
        page.addView(scroll, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));
        return page;
    }

    private LinearLayout column() {
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        return layout;
    }

    private ScrollView scrolling(LinearLayout content, float paddingDp) {
        ScrollView scroll = new ScrollView(this);
        int pad = UiTheme.dp(this, paddingDp);
        content.setPadding(pad, pad, pad, UiTheme.dp(this, 96));
        scroll.addView(content);
        return scroll;
    }

    // ---------------- 远程 Tab ----------------
    private LinearLayout buildRemotePane() {
        LinearLayout content = column();
        statusView = UiTheme.text(this, "我的电脑 · 未连接", 13, UiTheme.MUTED, false);
        content.addView(statusView);
        content.addView(space(10));

        // 本机 ID / 密码
        LinearLayout card = UiTheme.card(this, UiTheme.CARD, 18, 18);
        card.addView(UiTheme.text(this, "本机 ID / 密码", 14, UiTheme.MUTED, false));
        card.addView(UiTheme.text(this, "621 359 144", 26, UiTheme.TEXT, true));
        card.addView(UiTheme.text(this, "密码 Ab12Cd", 14, UiTheme.MUTED, false));
        content.addView(card);
        content.addView(space(18));

        // 远程 + 添加按钮
        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.addView(UiTheme.text(this, "远程", 17, UiTheme.TEXT, true));
        View spacer = new View(this);
        header.addView(spacer, new LinearLayout.LayoutParams(0, 1, 1f));
        TextView add = UiTheme.text(this, "＋", 22, UiTheme.ACCENT, true);
        add.setGravity(Gravity.CENTER);
        add.setBackground(UiTheme.rounded(this, UiTheme.CARD_SOFT, 20));
        add.setLayoutParams(new LinearLayout.LayoutParams(
                UiTheme.dp(this, 40), UiTheme.dp(this, 40)));
        add.setOnClickListener(v -> pushPage(buildConnectRemotePage()));
        header.addView(add);
        content.addView(header);
        content.addView(space(6));
        content.addView(UiTheme.text(this, "点 + 添加远程设备：输入设备代码后选择连接方式", 11.5f,
                UiTheme.FAINT, false));
        content.addView(space(12));

        // 最近连接（空态占位）
        LinearLayout recent = UiTheme.card(this, UiTheme.CARD, 16, 16);
        recent.addView(UiTheme.text(this, "最近连接", 13.5f, UiTheme.TEXT, true));
        recent.addView(space(6));
        recent.addView(UiTheme.text(this,
                "暂无记录。连接过的设备会出现在这里，可点 + 重新添加。", 11.5f, UiTheme.FAINT, false));
        content.addView(recent);
        content.addView(space(18));

        // 连接本设备
        content.addView(UiTheme.text(this, "连接本设备", 17, UiTheme.TEXT, true));
        content.addView(space(8));
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.addView(tile("手机投屏", "把画面发到电脑", v -> startMirror()), weight(1f, true));
        row.addView(tile("远程摄像头", "相机画面", v -> appendEvent("远程摄像头：待接入")), weight(1f, true));
        row.addView(tile("远程控制", "让他人操作本机", v -> appendEvent("远程控制：待接入")), weight(1f, false));
        content.addView(row);

        return buildStickyPage("SgLink", null, content);
    }

    // ---------------- 连接远程设备页（参考 ToDesk） ----------------
    private LinearLayout buildConnectRemotePage() {
        LinearLayout content = column();

        LinearLayout topBar = new LinearLayout(this);
        topBar.setOrientation(LinearLayout.HORIZONTAL);
        topBar.setGravity(Gravity.CENTER_VERTICAL);
        TextView back = UiTheme.text(this, "‹", 26, UiTheme.TEXT, true);
        back.setGravity(Gravity.CENTER);
        back.setLayoutParams(new LinearLayout.LayoutParams(
                UiTheme.dp(this, 36), UiTheme.dp(this, 36)));
        back.setOnClickListener(v -> popPage());
        topBar.addView(back);
        topBar.addView(UiTheme.text(this, "连接远程设备", 19, UiTheme.TEXT, true));
        content.addView(topBar);
        content.addView(space(16));

        // 代码输入
        EditText codeInput = new EditText(this);
        codeInput.setHint("请输入远程设备代码或别名");
        codeInput.setTextColor(UiTheme.TEXT);
        codeInput.setHintTextColor(UiTheme.FAINT);
        codeInput.setTextSize(15);
        codeInput.setSingleLine(true);
        codeInput.setBackground(UiTheme.roundedStroke(this, UiTheme.CARD, UiTheme.BORDER, 14));
        int pad = UiTheme.dp(this, 14);
        codeInput.setPadding(pad, pad, pad, pad);
        content.addView(codeInput);
        content.addView(space(14));

        // 模式单选
        LinearLayout modes = new LinearLayout(this);
        modes.setOrientation(LinearLayout.HORIZONTAL);
        String[] labels = {"远程控制", "文件传输", "终端", "协作会议"};
        TextView[] modeViews = new TextView[labels.length];
        final int[] selectedMode = {0};
        for (int index = 0; index < labels.length; index++) {
            TextView chip = UiTheme.text(this, labels[index], 12.5f,
                    index == 0 ? android.graphics.Color.WHITE : UiTheme.MUTED, index == 0);
            chip.setGravity(Gravity.CENTER);
            chip.setPadding(UiTheme.dp(this, 12), UiTheme.dp(this, 8),
                    UiTheme.dp(this, 12), UiTheme.dp(this, 8));
            chip.setBackground(UiTheme.rounded(this,
                    index == 0 ? UiTheme.ACCENT : UiTheme.CARD_SOFT, 12));
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
            params.setMargins(0, 0, UiTheme.dp(this, 6), 0);
            chip.setLayoutParams(params);
            final int slot = index;
            chip.setOnClickListener(v -> {
                selectedMode[0] = slot;
                for (int i = 0; i < modeViews.length; i++) {
                    boolean picked = i == slot;
                    modeViews[i].setTextColor(picked ? android.graphics.Color.WHITE : UiTheme.MUTED);
                    modeViews[i].setBackground(UiTheme.rounded(this,
                            picked ? UiTheme.ACCENT : UiTheme.CARD_SOFT, 12));
                }
            });
            modeViews[index] = chip;
            modes.addView(chip);
        }
        content.addView(modes);
        content.addView(space(16));

        // 免密 / 密码连接
        LinearLayout actions = new LinearLayout(this);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        TextView noPass = UiTheme.secondaryButton(this, "免密连接", v ->
                appendEvent("免密连接：" + codeInput.getText() + "（模式 " + selectedMode[0] + "）"));
        LinearLayout.LayoutParams left = new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
        left.setMargins(0, 0, UiTheme.dp(this, 6), 0);
        noPass.setLayoutParams(left);
        actions.addView(noPass);
        TextView withPass = UiTheme.primaryButton(this, "密码连接", v ->
                appendEvent("密码连接：" + codeInput.getText() + "（模式 " + selectedMode[0] + "）"));
        LinearLayout.LayoutParams right = new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
        right.setMargins(UiTheme.dp(this, 6), 0, 0, 0);
        withPass.setLayoutParams(right);
        actions.addView(withPass);
        content.addView(actions);
        content.addView(space(20));

        // 最近连接
        content.addView(UiTheme.text(this, "最近连接", 14, UiTheme.TEXT, true));
        content.addView(space(8));
        LinearLayout recentRow = new LinearLayout(this);
        recentRow.setOrientation(LinearLayout.HORIZONTAL);
        for (String name : new String[] {"172806415", "DESKTOP-H760B18", "HUAWEI-Y4K8P6"}) {
            LinearLayout item = column();
            item.setGravity(Gravity.CENTER_HORIZONTAL);
            TextView avatar = UiTheme.text(this, "●", 22, UiTheme.ACCENT, true);
            avatar.setGravity(Gravity.CENTER);
            avatar.setBackground(UiTheme.rounded(this, UiTheme.CARD_SOFT, 26));
            avatar.setLayoutParams(new LinearLayout.LayoutParams(
                    UiTheme.dp(this, 52), UiTheme.dp(this, 52)));
            item.addView(avatar);
            TextView label = UiTheme.text(this, name, 10.5f, UiTheme.MUTED, false);
            label.setGravity(Gravity.CENTER);
            label.setMaxLines(2);
            label.setPadding(0, UiTheme.dp(this, 6), 0, 0);
            item.addView(label);
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
            item.setLayoutParams(params);
            recentRow.addView(item);
        }
        content.addView(recentRow);
        content.addView(space(20));

        // 连接本设备（参考图3 底部区块）
        LinearLayout selfCard = UiTheme.card(this, UiTheme.CARD, 16, 16);
        selfCard.addView(UiTheme.text(this, "连接本设备", 14, UiTheme.TEXT, true));
        selfCard.addView(space(8));
        LinearLayout selfRow = new LinearLayout(this);
        selfRow.setOrientation(LinearLayout.HORIZONTAL);
        for (String item : new String[] {"手机投屏", "远程摄像头", "远程控制"}) {
            TextView chip = UiTheme.text(this, item, 12, UiTheme.MUTED, false);
            chip.setGravity(Gravity.CENTER);
            chip.setBackground(UiTheme.rounded(this, UiTheme.CARD_SOFT, 12));
            chip.setPadding(UiTheme.dp(this, 10), UiTheme.dp(this, 10),
                    UiTheme.dp(this, 10), UiTheme.dp(this, 10));
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
            params.setMargins(0, 0, UiTheme.dp(this, 6), 0);
            chip.setLayoutParams(params);
            chip.setOnClickListener(v -> {
                if ("手机投屏".equals(item)) {
                    startMirror();
                } else {
                    appendEvent(item + "：待接入");
                }
            });
            selfRow.addView(chip);
        }
        selfCard.addView(selfRow);
        content.addView(selfCard);

        return wrapPane(scrolling(content, 20));
    }

    // ---------------- 互联 Tab（只放互联能力） ----------------
    private LinearLayout buildInterconnectPane() {
        LinearLayout content = column();

        LinearLayout row1 = new LinearLayout(this);
        row1.setOrientation(LinearLayout.HORIZONTAL);
        row1.addView(tile("发送剪贴板", "把手机剪贴板发给电脑", v -> sendClipboard()), weight(1f, true));
        row1.addView(tile("电量", "上报当前电量", v -> {
            LinkService.sendBattery(88, true);
            appendEvent("已发送电量 88%");
        }), weight(1f, false));
        content.addView(row1);

        LinearLayout row2 = new LinearLayout(this);
        row2.setOrientation(LinearLayout.HORIZONTAL);
        row2.addView(tile("文件", "发送/接收文件", v -> appendEvent("文件传输：使用电脑端拖拽或测试文件")), weight(1f, true));
        row2.addView(tile("相册", "手机照片与截图", v -> appendEvent("相册：待接入 MediaStore 缩略图")), weight(1f, false));
        content.addView(row2);

        LinearLayout row3 = new LinearLayout(this);
        row3.setOrientation(LinearLayout.HORIZONTAL);
        row3.addView(tile("镜像画面", "手机屏幕 → 电脑", v -> startMirror()), weight(1f, true));
        row3.addView(tile("停止镜像", "结束屏幕共享", v -> stopMirror()), weight(1f, false));
        content.addView(row3);
        content.addView(space(16));

        content.addView(UiTheme.text(this, "事件", 13.5f, UiTheme.TEXT, true));
        content.addView(space(6));
        eventOutput = UiTheme.text(this, "", 11.5f, UiTheme.MUTED, false);
        LinearLayout logCard = UiTheme.card(this, UiTheme.CARD, 16, 14);
        logCard.addView(eventOutput);
        content.addView(logCard);

        return buildStickyPage("互联", "通知 · 剪贴板 · 文件 · 相册 · 镜像", content);
    }

    // ---------------- 聊天 Tab ----------------
    private LinearLayout buildChatPane() {
        LinearLayout content = column();

        chatOutput = UiTheme.text(this, "暂无消息", 13, UiTheme.MUTED, false);
        LinearLayout bubble = UiTheme.card(this, UiTheme.CARD, 16, 14);
        bubble.addView(chatOutput);
        content.addView(bubble);
        content.addView(space(12));

        LinearLayout inputRow = new LinearLayout(this);
        inputRow.setOrientation(LinearLayout.HORIZONTAL);
        chatInput = new EditText(this);
        chatInput.setHint("输入消息…");
        chatInput.setTextColor(UiTheme.TEXT);
        chatInput.setHintTextColor(UiTheme.FAINT);
        chatInput.setTextSize(14);
        chatInput.setSingleLine(true);
        chatInput.setBackground(UiTheme.rounded(this, UiTheme.CARD, 12));
        chatInput.setPadding(UiTheme.dp(this, 12), UiTheme.dp(this, 10),
                UiTheme.dp(this, 12), UiTheme.dp(this, 10));
        inputRow.addView(chatInput, new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        TextView send = UiTheme.primaryButton(this, "发送", v -> sendChat());
        LinearLayout.LayoutParams sendParams = new LinearLayout.LayoutParams(
                UiTheme.dp(this, 84), LinearLayout.LayoutParams.WRAP_CONTENT);
        sendParams.setMargins(UiTheme.dp(this, 8), 0, 0, 0);
        send.setLayoutParams(sendParams);
        inputRow.addView(send);
        content.addView(inputRow);

        return buildStickyPage("聊天", "纯文本 · 仅与已连接设备", content);
    }

    // ---------------- 我的 Tab（含主题切换） ----------------
    private LinearLayout buildProfilePane() {
        LinearLayout content = column();

        LinearLayout card = UiTheme.card(this, UiTheme.CARD, 18, 18);
        card.addView(UiTheme.text(this, "已配对设备", 14, UiTheme.TEXT, true));
        card.addView(UiTheme.text(this, "· 我的电脑 · Win11（已连接）", 12.5f, UiTheme.MUTED, false));
        card.addView(UiTheme.text(this, "· 公司电脑 · Win11（上次 2 小时前）", 12.5f, UiTheme.MUTED, false));
        content.addView(card);
        content.addView(space(14));

        // 外观：浅色 / 深色 / 跟随系统
        LinearLayout themeCard = UiTheme.card(this, UiTheme.CARD, 16, 16);
        themeCard.addView(UiTheme.text(this, "外观", 14, UiTheme.TEXT, true));
        themeCard.addView(space(8));
        LinearLayout themeRow = new LinearLayout(this);
        themeRow.setOrientation(LinearLayout.HORIZONTAL);
        int current = ThemeManager.mode();
        for (int mode = 0; mode < 3; mode++) {
            boolean picked = current == mode;
            TextView chip = UiTheme.text(this, ThemeManager.label(mode), 12.5f,
                    picked ? android.graphics.Color.WHITE : UiTheme.MUTED, picked);
            chip.setGravity(Gravity.CENTER);
            chip.setBackground(UiTheme.rounded(this,
                    picked ? UiTheme.ACCENT : UiTheme.CARD_SOFT, 12));
            chip.setPadding(UiTheme.dp(this, 12), UiTheme.dp(this, 10),
                    UiTheme.dp(this, 12), UiTheme.dp(this, 10));
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                    0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
            params.setMargins(0, 0, UiTheme.dp(this, 6), 0);
            chip.setLayoutParams(params);
            final int modeValue = mode;
            chip.setOnClickListener(v -> {
                ThemeManager.save(this, modeValue);
                recreateForTheme();
            });
            themeRow.addView(chip);
        }
        themeCard.addView(themeRow);
        content.addView(themeCard);
        content.addView(space(14));

        LinearLayout perm = UiTheme.card(this, UiTheme.CARD_SOFT, 16, 16);
        perm.addView(UiTheme.text(this, "权限状态", 14, UiTheme.TEXT, true));
        perm.addView(UiTheme.text(this, "通知使用权 · 已开启", 12, UiTheme.MUTED, false));
        perm.addView(UiTheme.text(this, "无障碍服务 · 已开启", 12, UiTheme.MUTED, false));
        perm.addView(UiTheme.text(this, "屏幕录制 · 开始镜像时授权", 12, UiTheme.MUTED, false));
        perm.setOnClickListener(v -> openNotificationAccess());
        content.addView(perm);

        return buildStickyPage("我的", "本地用户 · sglink.jdouzi.net", content);
    }

    // ---------------- 小工具 ----------------
    private LinearLayout wrapPane(View child) {
        LinearLayout pane = column();
        pane.addView(child, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));
        return pane;
    }

    private View space(float dp) {
        View view = new View(this);
        view.setLayoutParams(new LinearLayout.LayoutParams(1, UiTheme.dp(this, dp)));
        return view;
    }

    private LinearLayout.LayoutParams weight(float weight, boolean withRightMargin) {
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, weight);
        params.setMargins(0, 0, withRightMargin ? UiTheme.dp(this, 8) : 0, 0);
        return params;
    }

    private View tile(String title, String subtitle, View.OnClickListener listener) {
        LinearLayout tile = UiTheme.actionTile(this, title, subtitle, listener);
        tile.setLayoutParams(weight(1f, true));
        return tile;
    }

    // ---------------- 事件与连接 ----------------
    private void onLinkEvent(String line) {
        if (line.startsWith("p2p-failed:")) {
            appendEvent("P2P 打洞失败：" + line.substring("p2p-failed:".length()) + "，自动回落服务器中继");
            setStatus("P2P 失败，正在改走服务器…", UiTheme.WARN);
            new Handler(Looper.getMainLooper()).postDelayed(this::runRelayWith, 300);
            return;
        }
        if (line.startsWith("p2p-ready:")) {
            appendEvent("P2P 直连已建立：" + line.substring("p2p-ready:".length()));
            setStatus("已连接（P2P 直连）", UiTheme.SUCCESS);
            return;
        }
        if (line.startsWith("chat:")) {
            String payload = line.substring(5);
            String[] parts = payload.split("\\|", 2);
            String sender = parts.length > 1 ? parts[0] : "电脑";
            String body = parts.length > 1 ? parts[1] : payload;
            chatHistory.append(sender).append("：").append(body).append('\n');
            if (chatOutput != null) chatOutput.setText(chatHistory.toString().trim());
            return;
        }
        appendEvent(line);
    }

    private void setStatus(String text, int color) {
        new Handler(Looper.getMainLooper()).post(() -> {
            if (statusView != null) {
                statusView.setText(text);
                statusView.setTextColor(color);
            }
        });
    }

    private void appendEvent(String line) {
        new Handler(Looper.getMainLooper()).post(() -> {
            Log.i(TAG, line);
            eventHistory.append(line).append('\n');
            if (eventHistory.length() > 4000) {
                eventHistory.delete(0, eventHistory.length() - 3000);
            }
            if (eventOutput != null) eventOutput.setText(eventHistory.toString().trim());
        });
    }

    private void sendChat() {
        if (chatInput == null) return;
        String text = chatInput.getText().toString().trim();
        if (text.isEmpty()) return;
        int rc = LinkService.sendChat(text);
        chatInput.setText("");
        chatHistory.append("我：").append(text).append(rc == 0 ? "\n" : "（未连接）\n");
        if (chatOutput != null) chatOutput.setText(chatHistory.toString().trim());
    }

    private void sendClipboard() {
        ClipboardManager manager = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        if (manager == null || manager.getPrimaryClip() == null
                || manager.getPrimaryClip().getItemCount() == 0) {
            appendEvent("剪贴板为空");
            return;
        }
        CharSequence text = manager.getPrimaryClip().getItemAt(0).coerceToText(this);
        LinkService.sendClipboard(text.toString());
        appendEvent("已发送剪贴板：" + text);
    }

    private void openNotificationAccess() {
        try {
            startActivity(new Intent("android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS"));
        } catch (Throwable error) {
            appendEvent("无法打开通知使用权设置：" + error);
        }
    }

    private void startMirror() {
        if (!LinkService.isConnected()) {
            appendEvent("请先连接电脑，再开始镜像");
            return;
        }
        MediaProjectionManager manager =
                (MediaProjectionManager) getSystemService(MEDIA_PROJECTION_SERVICE);
        if (manager == null) {
            appendEvent("当前设备不支持屏幕镜像");
            return;
        }
        startActivityForResult(manager.createScreenCaptureIntent(), REQUEST_MEDIA_PROJECTION);
    }

    private void stopMirror() {
        Intent intent = new Intent(this, ScreenCaptureService.class);
        intent.setAction(ScreenCaptureService.ACTION_STOP);
        startService(intent);
        appendEvent("已请求停止镜像");
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != REQUEST_MEDIA_PROJECTION) return;
        if (resultCode != RESULT_OK || data == null) {
            appendEvent("录屏权限被拒绝");
            return;
        }
        Intent service = new Intent(this, ScreenCaptureService.class);
        service.setAction(ScreenCaptureService.ACTION_START);
        service.putExtra(ScreenCaptureService.EXTRA_RESULT_CODE, resultCode);
        service.putExtra(ScreenCaptureService.EXTRA_RESULT_DATA, data);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            startForegroundService(service);
        } else {
            startService(service);
        }
        appendEvent("已开始镜像");
    }

    private String[] parseHostPort(String input, int defaultPort) {
        String text = input == null ? "" : input.trim();
        if (text.isEmpty()) return new String[] {"10.0.2.2", String.valueOf(defaultPort)};
        int colon = text.lastIndexOf(':');
        if (colon > 0 && colon < text.length() - 1) {
            String host = text.substring(0, colon);
            try {
                int port = Integer.parseInt(text.substring(colon + 1));
                if (port > 0 && port < 65536) return new String[] {host, String.valueOf(port)};
            } catch (NumberFormatException ignored) {
                // 落回默认端口
            }
        }
        return new String[] {text, String.valueOf(defaultPort)};
    }

    private void runRelayWith() {
        String relay = getIntent() != null ? getIntent().getStringExtra("relay") : null;
        String room = getIntent() != null ? getIntent().getStringExtra("room") : null;
        if (relay != null && room != null) {
            runRelay(relay, room);
        } else {
            runRelay("sglink.jdouzi.net:443", "000000");
        }
    }

    private void runP2PWith() {
        String relay = getIntent() != null ? getIntent().getStringExtra("relay") : null;
        String room = getIntent() != null ? getIntent().getStringExtra("room") : null;
        if (relay != null && room != null) {
            runP2P(relay, room);
        }
    }

    private void runP2P(String server, String room) {
        setStatus("P2P 打洞中 · " + server, UiTheme.WARN);
        int handle = LinkService.startP2P(this, server, room,
                "00112233445566778899aabbccddeeff", "android-shell");
        if (handle < 0) {
            setStatus("P2P 启动失败 · code=" + handle, UiTheme.DANGER);
            appendEvent("P2P 启动失败 code=" + handle + "，将回落服务器中继");
            runRelay(server, room);
            return;
        }
        appendEvent("P2P 会话已启动 handle=" + handle);
    }

    private void runRelay(String host, String room) {
        new Thread(() -> {
            String[] parsed = parseHostPort(host, LINK_PORT);
            String target = parsed[0];
            int port = Integer.parseInt(parsed[1]);
            setStatus("连接中 · " + target + ":" + port, UiTheme.WARN);
            int fd = LinkService.start(this, target, port,
                    "00112233445566778899aabbccddeeff", "android-shell");
            if (fd < 0) {
                setStatus("连接失败 · " + target + ":" + port, UiTheme.DANGER);
                appendEvent("连接失败 code=" + fd + "（确认电脑已启动互联、防火墙放行）");
                return;
            }
            setStatus("已连接 · " + target + ":" + port, UiTheme.SUCCESS);
            appendEvent("连接成功 fd=" + fd + "（连接码 " + room + "）");
            LinkService.sendBattery(77, true);
        }).start();
    }

    private void listenLocalClipboard() {
        ClipboardManager manager = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        if (manager == null) return;
        manager.addPrimaryClipChangedListener(() -> {
            ClipData clip = manager.getPrimaryClip();
            if (clip != null && clip.getItemCount() > 0) {
                LinkService.sendClipboard(clip.getItemAt(0).coerceToText(this).toString());
            }
        });
    }
}
