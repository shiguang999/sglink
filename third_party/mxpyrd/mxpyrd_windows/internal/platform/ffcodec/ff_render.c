//go:build windows && cgo && ffmpeg

/* v1.28: graphics-card drawing for the viewer. The decoder (D3D11VA) and
 * this renderer share one D3D11 device; each decoded picture stays on the
 * card and a D3D11 video processor converts and scales it straight into a
 * swap chain on a child window over the picture area. Nothing is copied
 * back to memory and GDI (StretchDIBits) is not involved. */
#define COBJMACROS
#include "ff_codec.h"

#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <d3d11.h>
#include <dxgi.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/frame.h>
#include <libavutil/pixfmt.h>

/* Own copies of the interface ids, so no other object in the program has to
 * agree on who defines them (INITGUID). */
static const GUID rIID_ID3D11Texture2D = {0x6f15aaf2, 0xd208, 0x4e89, {0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c}};
static const GUID rIID_ID3D11VideoDevice = {0x10ec4d5b, 0x975a, 0x4689, {0xb9, 0xe4, 0xd0, 0xaa, 0xc3, 0x0f, 0xe3, 0x33}};
static const GUID rIID_ID3D11VideoContext = {0x61f21c45, 0x3c0e, 0x4a74, {0x9c, 0xea, 0x67, 0x10, 0x0d, 0x9a, 0xd5, 0xe4}};
static const GUID rIID_IDXGIDevice = {0x54ec77fa, 0x1377, 0x44e6, {0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c}};
static const GUID rIID_IDXGIFactory = {0x7b7166ec, 0x21c7, 0x44ae, {0xb2, 0x1a, 0xc9, 0xae, 0x32, 0x1a, 0xe3, 0x69}};
static const GUID rIID_ID3D10Multithread = {0x9b7e4e00, 0x342c, 0x4106, {0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6, 0x89, 0xf0}};

typedef HRESULT(WINAPI *PFN_CreateDevice)(IDXGIAdapter *, D3D_DRIVER_TYPE, HMODULE, UINT,
                                          const D3D_FEATURE_LEVEL *, UINT, UINT, ID3D11Device **,
                                          D3D_FEATURE_LEVEL *, ID3D11DeviceContext **);

struct FFRender {
    LONG refs;
    HWND hwnd;
    AVBufferRef *hwdev;            /* FFmpeg D3D11VA device around dev */
    AVD3D11VADeviceContext *hw;    /* its lock is shared with the decoder */
    ID3D11Device *dev;
    ID3D11DeviceContext *ctx;
    ID3D11VideoDevice *vdev;
    ID3D11VideoContext *vctx;
    IDXGISwapChain *swap;
    ID3D11VideoProcessorOutputView *outView;
    ID3D11VideoProcessorEnumerator *venum;
    ID3D11VideoProcessor *vp;
    int vpInW, vpInH, vpOutW, vpOutH;
    int outW, outH;   /* swap chain size */
    int wantW, wantH; /* size the window asked for */
    AVFrame *last;    /* newest picture, re-drawn after a resize */
    int failed;       /* drawing failed; the decoder copies back instead */
    char why[160];
};

static void r_lock(FFRender *r) { r->hw->lock(r->hw->lock_ctx); }
static void r_unlock(FFRender *r) { r->hw->unlock(r->hw->lock_ctx); }

static void r_note(FFRender *r, const char *what, HRESULT hr) {
    snprintf(r->why, sizeof(r->why), "%s（0x%08lx）", what, (unsigned long)hr);
}

FFRender *ff_render_open(void *hwnd, int w, int h, char *err, int err_cap) {
    HMODULE m = LoadLibraryA("d3d11.dll");
    PFN_CreateDevice create = m ? (PFN_CreateDevice)(void *)GetProcAddress(m, "D3D11CreateDevice") : NULL;
    if (!create) {
        snprintf(err, err_cap, "没有 d3d11.dll");
        return NULL;
    }
    ID3D11Device *dev = NULL;
    ID3D11DeviceContext *ctx = NULL;
    static const D3D_FEATURE_LEVEL levels[] = {D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0,
                                               D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0};
    UINT flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    HRESULT hr = create(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, flags, levels, 4, D3D11_SDK_VERSION, &dev, NULL, &ctx);
    if (FAILED(hr)) {
        /* 11.1 is unknown before Windows 8: try without it. */
        hr = create(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, flags, levels + 1, 3, D3D11_SDK_VERSION, &dev, NULL, &ctx);
    }
    if (FAILED(hr)) {
        snprintf(err, err_cap, "创建 D3D11 设备失败（0x%08lx）", (unsigned long)hr);
        return NULL;
    }
    ID3D10Multithread *mt = NULL;
    if (SUCCEEDED(ID3D11Device_QueryInterface(dev, &rIID_ID3D10Multithread, (void **)&mt))) {
        ID3D10Multithread_SetMultithreadProtected(mt, TRUE);
        ID3D10Multithread_Release(mt);
    }
    FFRender *r = calloc(1, sizeof(FFRender));
    r->refs = 1;
    r->hwnd = (HWND)hwnd;
    r->dev = dev;
    r->ctx = ctx;
    if (FAILED(hr = ID3D11Device_QueryInterface(dev, &rIID_ID3D11VideoDevice, (void **)&r->vdev)) ||
        FAILED(hr = ID3D11DeviceContext_QueryInterface(ctx, &rIID_ID3D11VideoContext, (void **)&r->vctx))) {
        snprintf(err, err_cap, "显卡没有视频处理接口（0x%08lx）", (unsigned long)hr);
        ff_render_close(r);
        return NULL;
    }
    /* Swap chain for the child window (bitblt model: works on Windows 7 and
     * inside child windows; one buffer, no vsync wait). */
    IDXGIDevice *xdev = NULL;
    IDXGIAdapter *adapter = NULL;
    IDXGIFactory *factory = NULL;
    hr = ID3D11Device_QueryInterface(dev, &rIID_IDXGIDevice, (void **)&xdev);
    if (SUCCEEDED(hr)) hr = IDXGIDevice_GetAdapter(xdev, &adapter);
    if (SUCCEEDED(hr)) hr = IDXGIAdapter_GetParent(adapter, &rIID_IDXGIFactory, (void **)&factory);
    if (SUCCEEDED(hr)) {
        DXGI_SWAP_CHAIN_DESC sd;
        memset(&sd, 0, sizeof(sd));
        sd.BufferDesc.Width = w > 0 ? w : 1;
        sd.BufferDesc.Height = h > 0 ? h : 1;
        sd.BufferDesc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        sd.SampleDesc.Count = 1;
        sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        sd.BufferCount = 1;
        sd.OutputWindow = r->hwnd;
        sd.Windowed = TRUE;
        sd.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
        hr = IDXGIFactory_CreateSwapChain(factory, (IUnknown *)dev, &sd, &r->swap);
        if (SUCCEEDED(hr)) {
            IDXGIFactory_MakeWindowAssociation(factory, r->hwnd, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES);
            r->outW = sd.BufferDesc.Width;
            r->outH = sd.BufferDesc.Height;
            r->wantW = r->outW;
            r->wantH = r->outH;
        }
    }
    if (factory) IDXGIFactory_Release(factory);
    if (adapter) IDXGIAdapter_Release(adapter);
    if (xdev) IDXGIDevice_Release(xdev);
    if (FAILED(hr)) {
        snprintf(err, err_cap, "创建交换链失败（0x%08lx）", (unsigned long)hr);
        ff_render_close(r);
        return NULL;
    }
    /* FFmpeg's D3D11VA device around ours: decoders take a reference and
     * share its lock with the drawing below. */
    r->hwdev = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
    if (!r->hwdev) {
        snprintf(err, err_cap, "FFmpeg 不支持 D3D11VA");
        ff_render_close(r);
        return NULL;
    }
    AVHWDeviceContext *dc = (AVHWDeviceContext *)r->hwdev->data;
    r->hw = (AVD3D11VADeviceContext *)dc->hwctx;
    r->hw->device = dev;
    ID3D11Device_AddRef(dev);
    int ar = av_hwdevice_ctx_init(r->hwdev);
    if (ar < 0) {
        av_buffer_unref(&r->hwdev);
        r->hw = NULL;
        snprintf(err, err_cap, "FFmpeg D3D11VA 设备初始化失败（%d）", ar);
        ff_render_close(r);
        return NULL;
    }
    r->last = av_frame_alloc();
    return r;
}

AVBufferRef *ff_render_device(FFRender *r) { return r ? r->hwdev : NULL; }

void ff_render_ref(FFRender *r) { InterlockedIncrement(&r->refs); }

static void r_release_views(FFRender *r) {
    if (r->outView) { ID3D11VideoProcessorOutputView_Release(r->outView); r->outView = NULL; }
}

static void r_release_vp(FFRender *r) {
    if (r->vp) { ID3D11VideoProcessor_Release(r->vp); r->vp = NULL; }
    if (r->venum) { ID3D11VideoProcessorEnumerator_Release(r->venum); r->venum = NULL; }
    r->vpInW = r->vpInH = r->vpOutW = r->vpOutH = 0;
}

void ff_render_close(FFRender *r) {
    if (!r || InterlockedDecrement(&r->refs) > 0) return;
    if (r->last) av_frame_free(&r->last);
    r_release_views(r);
    r_release_vp(r);
    if (r->swap) IDXGISwapChain_Release(r->swap);
    if (r->vctx) ID3D11VideoContext_Release(r->vctx);
    if (r->vdev) ID3D11VideoDevice_Release(r->vdev);
    av_buffer_unref(&r->hwdev);
    if (r->ctx) ID3D11DeviceContext_Release(r->ctx);
    if (r->dev) ID3D11Device_Release(r->dev);
    free(r);
}

/* Called with the lock held. */
static int r_resize_locked(FFRender *r) {
    if (r->wantW == r->outW && r->wantH == r->outH) return 0;
    r_release_views(r);
    HRESULT hr = IDXGISwapChain_ResizeBuffers(r->swap, 0, r->wantW, r->wantH, DXGI_FORMAT_UNKNOWN, 0);
    if (FAILED(hr)) {
        r_note(r, "调整交换链大小失败", hr);
        return -1;
    }
    r->outW = r->wantW;
    r->outH = r->wantH;
    return 0;
}

static int r_draw_locked(FFRender *r, AVFrame *f) {
    HRESULT hr;
    if (r_resize_locked(r) < 0) return -1;
    if (f->format != AV_PIX_FMT_D3D11 || !f->data[0]) return -1;
    ID3D11Texture2D *tex = (ID3D11Texture2D *)f->data[0];
    UINT slice = (UINT)(intptr_t)f->data[1];
    int inW = f->width, inH = f->height;
    if (!r->vp || r->vpInW != inW || r->vpInH != inH || r->vpOutW != r->outW || r->vpOutH != r->outH) {
        r_release_vp(r);
        r_release_views(r);
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC cd;
        memset(&cd, 0, sizeof(cd));
        cd.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        cd.InputWidth = inW;
        cd.InputHeight = inH;
        cd.OutputWidth = r->outW;
        cd.OutputHeight = r->outH;
        cd.InputFrameRate.Numerator = 60;
        cd.InputFrameRate.Denominator = 1;
        cd.OutputFrameRate = cd.InputFrameRate;
        cd.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        if (FAILED(hr = ID3D11VideoDevice_CreateVideoProcessorEnumerator(r->vdev, &cd, &r->venum))) {
            r_note(r, "创建视频处理器失败", hr);
            return -1;
        }
        if (FAILED(hr = ID3D11VideoDevice_CreateVideoProcessor(r->vdev, r->venum, 0, &r->vp))) {
            r_note(r, "创建视频处理器失败", hr);
            r_release_vp(r);
            return -1;
        }
        r->vpInW = inW;
        r->vpInH = inH;
        r->vpOutW = r->outW;
        r->vpOutH = r->outH;
    }
    if (!r->outView) {
        ID3D11Texture2D *back = NULL;
        if (FAILED(hr = IDXGISwapChain_GetBuffer(r->swap, 0, &rIID_ID3D11Texture2D, (void **)&back))) {
            r_note(r, "取交换链缓冲失败", hr);
            return -1;
        }
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC od;
        memset(&od, 0, sizeof(od));
        od.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
        hr = ID3D11VideoDevice_CreateVideoProcessorOutputView(r->vdev, (ID3D11Resource *)back, r->venum, &od, &r->outView);
        ID3D11Texture2D_Release(back);
        if (FAILED(hr)) {
            r_note(r, "创建输出视图失败", hr);
            return -1;
        }
    }
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC id;
    memset(&id, 0, sizeof(id));
    id.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
    id.Texture2D.ArraySlice = slice;
    ID3D11VideoProcessorInputView *inView = NULL;
    if (FAILED(hr = ID3D11VideoDevice_CreateVideoProcessorInputView(r->vdev, (ID3D11Resource *)tex, r->venum, &id, &inView))) {
        r_note(r, "创建输入视图失败", hr);
        return -1;
    }
    /* Same colour maths as the software path: BT.709 when the stream says
     * so, BT.601 otherwise; limited range unless marked full. */
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE in;
    memset(&in, 0, sizeof(in));
    in.YCbCr_Matrix = f->colorspace == AVCOL_SPC_BT709 ? 1 : 0;
    in.Nominal_Range = f->color_range == AVCOL_RANGE_JPEG ? D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255
                                                          : D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235;
    ID3D11VideoContext_VideoProcessorSetStreamColorSpace(r->vctx, r->vp, 0, &in);
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE out;
    memset(&out, 0, sizeof(out));
    ID3D11VideoContext_VideoProcessorSetOutputColorSpace(r->vctx, r->vp, &out);
    ID3D11VideoContext_VideoProcessorSetStreamFrameFormat(r->vctx, r->vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
    ID3D11VideoContext_VideoProcessorSetStreamAutoProcessingMode(r->vctx, r->vp, 0, FALSE);
    RECT src = {0, 0, inW, inH};
    RECT dst = {0, 0, r->outW, r->outH};
    ID3D11VideoContext_VideoProcessorSetStreamSourceRect(r->vctx, r->vp, 0, TRUE, &src);
    ID3D11VideoContext_VideoProcessorSetStreamDestRect(r->vctx, r->vp, 0, TRUE, &dst);
    ID3D11VideoContext_VideoProcessorSetOutputTargetRect(r->vctx, r->vp, TRUE, &dst);
    D3D11_VIDEO_PROCESSOR_STREAM st;
    memset(&st, 0, sizeof(st));
    st.Enable = TRUE;
    st.pInputSurface = inView;
    hr = ID3D11VideoContext_VideoProcessorBlt(r->vctx, r->vp, r->outView, 0, 1, &st);
    ID3D11VideoProcessorInputView_Release(inView);
    if (FAILED(hr)) {
        r_note(r, "显卡转换画面失败", hr);
        return -1;
    }
    hr = IDXGISwapChain_Present(r->swap, 0, 0);
    if (FAILED(hr)) {
        r_note(r, "显示画面失败", hr);
        return -1;
    }
    return 0;
}

int ff_render_frame(FFRender *r, AVFrame *f) {
    if (!r || r->failed) return -1;
    r_lock(r);
    int rc = r_draw_locked(r, f);
    if (rc == 0) {
        av_frame_unref(r->last);
        av_frame_ref(r->last, f);
    } else {
        r->failed = 1;
    }
    r_unlock(r);
    return rc;
}

/* The window's picture area changed size (UI thread): resize the swap chain
 * and draw the newest picture again at once. */
void ff_render_resize(FFRender *r, int w, int h) {
    if (!r || w <= 0 || h <= 0) return;
    r_lock(r);
    r->wantW = w;
    r->wantH = h;
    if (!r->failed && r->last && r->last->data[0]) {
        if (r_draw_locked(r, r->last) < 0) r->failed = 1;
    } else if (!r->failed) {
        r_resize_locked(r);
    }
    r_unlock(r);
}

/* The child window was uncovered: show the newest picture again. */
void ff_render_redraw(FFRender *r) {
    if (!r) return;
    r_lock(r);
    if (!r->failed && r->last && r->last->data[0]) {
        if (r_draw_locked(r, r->last) < 0) r->failed = 1;
    }
    r_unlock(r);
}

int ff_render_failed(FFRender *r, char *why, int cap) {
    if (!r) return 1;
    if (why && cap > 0) snprintf(why, cap, "%s", r->why);
    return r->failed;
}
