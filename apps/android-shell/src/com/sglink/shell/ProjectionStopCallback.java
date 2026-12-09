// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.media.projection.MediaProjection;
import android.util.Log;

/** MediaProjection 停止回调（顶级类，避免匿名内部类触发 d8 崩溃）。 */
final class ProjectionStopCallback extends MediaProjection.Callback {
    private static final String TAG = "SgLinkShell";
    private final ScreenCaptureService service;

    ProjectionStopCallback(ScreenCaptureService service) {
        this.service = service;
    }

    @Override
    public void onStop() {
        Log.i(TAG, "系统已停止屏幕共享");
        service.handleProjectionStop();
    }
}
