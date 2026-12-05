/*
 * Media Foundation H.264 / H.265 video codec shim for the LAN remote
 * assistance tool.
 *
 * Compiled with cgo (mingw-w64). Media Foundation is loaded at run time with
 * LoadLibrary / GetProcAddress, so the executable has no static import of
 * mfplat.dll and still starts where Media Foundation is missing (Windows N
 * editions without the Media Feature Pack, Server Core / Server without the
 * Desktop Experience); the Go side then keeps streaming JPEG.
 *
 * Every GUID is defined locally (values copied from the Windows SDK), so no
 * uuid import library is needed either.
 *
 * Threading: each encoder / decoder is created and used on one OS thread
 * that called mxpyrd_mf_thread_init (COM MTA). Hardware encoders are
 * asynchronous MFTs; their events are received through an IMFAsyncCallback
 * implemented below and waited for with a Win32 event, so waits have real
 * millisecond timeouts.
 */

#define COBJMACROS
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif

#include "mf_codec.h"

#include <windows.h>
#include <objbase.h>
#include <oleauto.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mftransform.h>
#include <mferror.h>
#include <strmif.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ------------------------------------------------------------------------ */
/* GUIDs                                                                     */

#define LGUID(name, l, w1, w2, b1, b2, b3, b4, b5, b6, b7, b8) \
    static const GUID name = {l, w1, w2, {b1, b2, b3, b4, b5, b6, b7, b8}}

LGUID(L_MFMediaType_Video, 0x73646976, 0x0000, 0x0010, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71);
LGUID(L_MFVideoFormat_H264, 0x34363248, 0x0000, 0x0010, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71);
LGUID(L_MFVideoFormat_HEVC, 0x43564548, 0x0000, 0x0010, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71);
LGUID(L_MFVideoFormat_NV12, 0x3231564e, 0x0000, 0x0010, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71);
LGUID(L_MFT_CATEGORY_VIDEO_ENCODER, 0xf79eac7d, 0xe545, 0x4387, 0xbd, 0xee, 0xd6, 0x47, 0xd7, 0xbd, 0xe4, 0x2a);
LGUID(L_MFT_CATEGORY_VIDEO_DECODER, 0xd6c02d4b, 0x6833, 0x45b4, 0x97, 0x1a, 0x05, 0xa4, 0xb0, 0x4b, 0xab, 0x91);
LGUID(L_MF_MT_MAJOR_TYPE, 0x48eba18e, 0xf8c9, 0x4687, 0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f);
LGUID(L_MF_MT_SUBTYPE, 0xf7e34c9a, 0x42e8, 0x4714, 0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5);
LGUID(L_MF_MT_FRAME_SIZE, 0x1652c33d, 0xd6b2, 0x4012, 0xb8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xa3, 0x7d);
LGUID(L_MF_MT_FRAME_RATE, 0xc459a2e8, 0x3d2c, 0x4e44, 0xb1, 0x32, 0xfe, 0xe5, 0x15, 0x6c, 0x7b, 0xb0);
LGUID(L_MF_MT_PIXEL_ASPECT_RATIO, 0xc6376a1e, 0x8d0a, 0x4027, 0xbe, 0x45, 0x6d, 0x9a, 0x0a, 0xd3, 0x9b, 0xb6);
LGUID(L_MF_MT_INTERLACE_MODE, 0xe2724bb8, 0xe676, 0x4806, 0xb4, 0xb2, 0xa8, 0xd6, 0xef, 0xb4, 0x4c, 0xcd);
LGUID(L_MF_MT_AVG_BITRATE, 0x20332624, 0xfb0d, 0x4d9e, 0xbd, 0x0d, 0xcb, 0xf6, 0x78, 0x6c, 0x10, 0x2e);
LGUID(L_MF_MT_MPEG2_PROFILE, 0xad76a80b, 0x2d5c, 0x4e0b, 0xb3, 0x75, 0x64, 0xe5, 0x20, 0x13, 0x70, 0x36);
LGUID(L_MF_MT_MPEG_SEQUENCE_HEADER, 0x3c036de7, 0x3ad0, 0x4c9e, 0x92, 0x16, 0xee, 0x6d, 0x6a, 0xc2, 0x1c, 0xb3);
LGUID(L_MF_MT_DEFAULT_STRIDE, 0x644b4e48, 0x1e02, 0x4516, 0xb0, 0xeb, 0xc0, 0x1c, 0xa9, 0xd4, 0x9a, 0xc6);
LGUID(L_MF_MT_VIDEO_NOMINAL_RANGE, 0xc21b8ee5, 0xb956, 0x4071, 0x8d, 0xaf, 0x32, 0x5e, 0xdf, 0x5c, 0xab, 0x11);
LGUID(L_MF_MT_YUV_MATRIX, 0x3e23d450, 0x2c75, 0x4d25, 0xa0, 0x0e, 0xb9, 0x16, 0x70, 0xd1, 0x23, 0x27);
LGUID(L_MF_TRANSFORM_ASYNC, 0xf81a699a, 0x649a, 0x497d, 0x8c, 0x73, 0x29, 0xf8, 0xfe, 0xd6, 0xad, 0x7a);
LGUID(L_MF_TRANSFORM_ASYNC_UNLOCK, 0xe5666d6b, 0x3422, 0x4eb6, 0xa4, 0x21, 0xda, 0x7d, 0xb1, 0xf8, 0xe2, 0x07);
LGUID(L_MF_LOW_LATENCY, 0x9c27891a, 0xed7a, 0x40e1, 0x88, 0xe8, 0xb2, 0x27, 0x27, 0xa0, 0x24, 0xee);
LGUID(L_MFT_FRIENDLY_NAME_Attribute, 0x314ffbae, 0x5b41, 0x4c95, 0x9c, 0x19, 0x4e, 0x7d, 0x58, 0x6f, 0xac, 0xe3);
LGUID(L_MFSampleExtension_CleanPoint, 0x9cdf01d8, 0xa0f0, 0x43ba, 0xb0, 0x77, 0xea, 0xa0, 0x6c, 0xbd, 0x72, 0x8a);
LGUID(L_IID_IUnknown, 0x00000000, 0x0000, 0x0000, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46);
LGUID(L_IID_IMFTransform, 0xbf94c121, 0x5b05, 0x4e6f, 0x80, 0x00, 0xba, 0x59, 0x89, 0x61, 0x41, 0x4d);
LGUID(L_IID_ICodecAPI, 0x901db4c7, 0x31ce, 0x41a2, 0x85, 0xdc, 0x8f, 0xa0, 0xbf, 0x41, 0xb8, 0xda);
LGUID(L_IID_IMFMediaEventGenerator, 0x2cd0bd52, 0xbcd5, 0x4b89, 0xb6, 0x2c, 0xea, 0xdc, 0x0c, 0x03, 0x1e, 0x7d);
LGUID(L_IID_IMFShutdown, 0x97ec2ea4, 0x0e42, 0x4937, 0x97, 0xac, 0x9d, 0x6d, 0x32, 0x88, 0x24, 0xe1);
LGUID(L_IID_IMF2DBuffer, 0x7dc9d5f9, 0x9ed9, 0x44ec, 0x9b, 0xbf, 0x06, 0x00, 0xbb, 0x58, 0x9f, 0xbb);
LGUID(L_IID_IMFAsyncCallback, 0xa27003cf, 0x2354, 0x4f2a, 0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e);
LGUID(L_CLSID_CMSH264EncoderMFT, 0x6ca50344, 0x051a, 0x4ded, 0x97, 0x79, 0xa4, 0x33, 0x05, 0x16, 0x5e, 0x35);
LGUID(L_CLSID_CMSH264DecoderMFT, 0x62ce7e72, 0x4c71, 0x4d20, 0xb1, 0x5d, 0x45, 0x28, 0x31, 0xa8, 0x7d, 0x9d);
LGUID(L_CODECAPI_AVEncCommonRateControlMode, 0x1c0608e9, 0x370c, 0x4710, 0x8a, 0x58, 0xcb, 0x61, 0x81, 0xc4, 0x24, 0x23);
LGUID(L_CODECAPI_AVEncCommonMeanBitRate, 0xf7222374, 0x2144, 0x4815, 0xb5, 0x50, 0xa3, 0x7f, 0x8e, 0x12, 0xee, 0x52);
LGUID(L_CODECAPI_AVEncVideoForceKeyFrame, 0x398c1b98, 0x8353, 0x475a, 0x9e, 0xf2, 0x8f, 0x26, 0x5d, 0x26, 0x03, 0x45);
LGUID(L_CODECAPI_AVEncMPVGOPSize, 0x95f31b26, 0x95a4, 0x41aa, 0x93, 0x03, 0x24, 0x6a, 0x7f, 0xc6, 0xee, 0xf1);
LGUID(L_CODECAPI_AVEncMPVDefaultBPictureCount, 0x8d390aac, 0xdc5c, 0x4200, 0xb5, 0x7f, 0x81, 0x4d, 0x04, 0xba, 0xba, 0xb2);
LGUID(L_CODECAPI_AVLowLatencyMode, 0x9c27891a, 0xed7a, 0x40e1, 0x88, 0xe8, 0xb2, 0x27, 0x27, 0xa0, 0x24, 0xee);

/* Values from the SDK enums, spelled out to stay independent of header
 * versions. */
#define L_MFVideoInterlace_Progressive 2
#define L_MFNominalRange_16_235 2
#define L_MFVideoTransferMatrix_BT601 2
#define L_RC_CBR 0 /* eAVEncCommonRateControlMode_CBR */
#define L_H264_PROFILE_MAIN 77
#define L_H264_PROFILE_BASE 66
#define L_HEVC_PROFILE_MAIN 1
#define L_METransformNeedInput 601
#define L_METransformHaveOutput 602
#define L_MEError 1
#define L_MF_VERSION 0x00020070 /* MF_SDK_VERSION << 16 | MF_API_VERSION (Win7) */
#define L_MFSTARTUP_LITE 1

static const GUID *subtype_for(int codec) {
    return codec == MXPYRD_CODEC_H265 ? &L_MFVideoFormat_HEVC : &L_MFVideoFormat_H264;
}

/* ------------------------------------------------------------------------ */
/* Dynamically loaded Media Foundation entry points                         */

typedef HRESULT(WINAPI *pfnMFStartup)(ULONG, DWORD);
typedef HRESULT(WINAPI *pfnMFTEnumEx)(GUID, UINT32, const MFT_REGISTER_TYPE_INFO *,
                                      const MFT_REGISTER_TYPE_INFO *, IMFActivate ***, UINT32 *);
typedef HRESULT(WINAPI *pfnMFCreateSample)(IMFSample **);
typedef HRESULT(WINAPI *pfnMFCreateMemoryBuffer)(DWORD, IMFMediaBuffer **);
typedef HRESULT(WINAPI *pfnMFCreateMediaType)(IMFMediaType **);

static struct {
    int state; /* 0 untried, 1 ok, -1 failed */
    char err[256];
    pfnMFStartup Startup;
    pfnMFTEnumEx TEnumEx;
    pfnMFCreateSample CreateSample;
    pfnMFCreateMemoryBuffer CreateMemoryBuffer;
    pfnMFCreateMediaType CreateMediaType;
} mf;

static void set_err(char *err, int cap, const char *fmt, ...) {
    if (err == NULL || cap <= 0) {
        return;
    }
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(err, (size_t)cap, fmt, ap);
    va_end(ap);
    err[cap - 1] = '\0';
}

int mxpyrd_mf_thread_init(void) {
    HRESULT hr = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    return SUCCEEDED(hr) || hr == RPC_E_CHANGED_MODE;
}

void mxpyrd_mf_thread_uninit(void) { CoUninitialize(); }

int mxpyrd_mf_startup(char *err, int cap) {
    /* Called from Go under a sync.Once-like lock; no extra locking here. */
    if (mf.state == 1) {
        return 1;
    }
    if (mf.state == -1) {
        set_err(err, cap, "%s", mf.err);
        return 0;
    }
    HMODULE dll = LoadLibraryW(L"mfplat.dll");
    if (dll == NULL) {
        mf.state = -1;
        set_err(mf.err, sizeof(mf.err), "系统缺少 Media Foundation（mfplat.dll），可能是 N 版 Windows 或未安装桌面体验");
        set_err(err, cap, "%s", mf.err);
        return 0;
    }
    mf.Startup = (pfnMFStartup)(void *)GetProcAddress(dll, "MFStartup");
    mf.TEnumEx = (pfnMFTEnumEx)(void *)GetProcAddress(dll, "MFTEnumEx");
    mf.CreateSample = (pfnMFCreateSample)(void *)GetProcAddress(dll, "MFCreateSample");
    mf.CreateMemoryBuffer = (pfnMFCreateMemoryBuffer)(void *)GetProcAddress(dll, "MFCreateMemoryBuffer");
    mf.CreateMediaType = (pfnMFCreateMediaType)(void *)GetProcAddress(dll, "MFCreateMediaType");
    if (!mf.Startup || !mf.TEnumEx || !mf.CreateSample || !mf.CreateMemoryBuffer || !mf.CreateMediaType) {
        mf.state = -1;
        set_err(mf.err, sizeof(mf.err), "mfplat.dll 版本过旧（需要 Windows 7 及以上）");
        set_err(err, cap, "%s", mf.err);
        return 0;
    }
    HRESULT hr = mf.Startup(L_MF_VERSION, L_MFSTARTUP_LITE);
    if (FAILED(hr)) {
        mf.state = -1;
        set_err(mf.err, sizeof(mf.err), "MFStartup 失败 (0x%08lx)", (unsigned long)hr);
        set_err(err, cap, "%s", mf.err);
        return 0;
    }
    mf.state = 1;
    return 1;
}

/* ------------------------------------------------------------------------ */
/* Helpers                                                                   */

#define SAFE_RELEASE(p)                             \
    do {                                            \
        if ((p) != NULL) {                          \
            (p)->lpVtbl->Release(p);                \
            (p) = NULL;                             \
        }                                           \
    } while (0)

static UINT64 pack2(UINT32 hi, UINT32 lo) { return ((UINT64)hi << 32) | lo; }

static void wide_to_utf8(const WCHAR *w, char *out, int cap) {
    if (cap <= 0) {
        return;
    }
    out[0] = '\0';
    if (w == NULL) {
        return;
    }
    int n = WideCharToMultiByte(CP_UTF8, 0, w, -1, out, cap, NULL, NULL);
    if (n <= 0) {
        out[0] = '\0';
    }
    out[cap - 1] = '\0';
}

static void activate_name(IMFActivate *act, char *out, int cap) {
    WCHAR *name = NULL;
    UINT32 len = 0;
    out[0] = '\0';
    if (SUCCEEDED(IMFActivate_GetAllocatedString(act, &L_MFT_FRIENDLY_NAME_Attribute, &name, &len))) {
        wide_to_utf8(name, out, cap);
        CoTaskMemFree(name);
    }
    if (out[0] == '\0') {
        snprintf(out, (size_t)cap, "未命名 MFT");
    }
}

static void free_activates(IMFActivate **acts, UINT32 n) {
    if (acts == NULL) {
        return;
    }
    for (UINT32 i = 0; i < n; i++) {
        SAFE_RELEASE(acts[i]);
    }
    CoTaskMemFree(acts);
}

static HRESULT codecapi_set_u32(ICodecAPI *api, const GUID *key, UINT32 v) {
    if (api == NULL) {
        return E_NOINTERFACE;
    }
    VARIANT var;
    memset(&var, 0, sizeof(var));
    var.vt = VT_UI4;
    var.ulVal = v;
    return ICodecAPI_SetValue(api, key, &var);
}

static HRESULT codecapi_set_bool(ICodecAPI *api, const GUID *key, int v) {
    if (api == NULL) {
        return E_NOINTERFACE;
    }
    VARIANT var;
    memset(&var, 0, sizeof(var));
    var.vt = VT_BOOL;
    var.boolVal = v ? VARIANT_TRUE : VARIANT_FALSE;
    return ICodecAPI_SetValue(api, key, &var);
}

static void get_stream_ids(IMFTransform *mft, DWORD *in_id, DWORD *out_id) {
    DWORD ins = 0, outs = 0;
    *in_id = 0;
    *out_id = 0;
    if (SUCCEEDED(IMFTransform_GetStreamCount(mft, &ins, &outs)) && ins == 1 && outs == 1) {
        DWORD i = 0, o = 0;
        if (SUCCEEDED(IMFTransform_GetStreamIDs(mft, 1, &i, 1, &o))) {
            *in_id = i;
            *out_id = o;
        }
    }
}

static IMFSample *make_sample(const unsigned char *data, DWORD len, LONGLONG ts, LONGLONG dur) {
    IMFMediaBuffer *buf = NULL;
    IMFSample *s = NULL;
    BYTE *p = NULL;
    if (FAILED(mf.CreateMemoryBuffer(len, &buf))) {
        return NULL;
    }
    if (FAILED(IMFMediaBuffer_Lock(buf, &p, NULL, NULL))) {
        SAFE_RELEASE(buf);
        return NULL;
    }
    memcpy(p, data, len);
    IMFMediaBuffer_Unlock(buf);
    IMFMediaBuffer_SetCurrentLength(buf, len);
    if (FAILED(mf.CreateSample(&s))) {
        SAFE_RELEASE(buf);
        return NULL;
    }
    IMFSample_AddBuffer(s, buf);
    SAFE_RELEASE(buf);
    IMFSample_SetSampleTime(s, ts);
    IMFSample_SetSampleDuration(s, dur);
    return s;
}

static IMFSample *make_empty_sample(DWORD cap) {
    IMFMediaBuffer *buf = NULL;
    IMFSample *s = NULL;
    if (FAILED(mf.CreateMemoryBuffer(cap, &buf))) {
        return NULL;
    }
    if (FAILED(mf.CreateSample(&s))) {
        SAFE_RELEASE(buf);
        return NULL;
    }
    IMFSample_AddBuffer(s, buf);
    SAFE_RELEASE(buf);
    return s;
}

static void reset_sample(IMFSample *s) {
    IMFMediaBuffer *buf = NULL;
    if (s != NULL && SUCCEEDED(IMFSample_GetBufferByIndex(s, 0, &buf))) {
        IMFMediaBuffer_SetCurrentLength(buf, 0);
        SAFE_RELEASE(buf);
    }
}

static void shutdown_mft(IMFTransform *mft) {
    IMFShutdown *sd = NULL;
    if (mft != NULL && SUCCEEDED(IMFTransform_QueryInterface(mft, &L_IID_IMFShutdown, (void **)&sd))) {
        IMFShutdown_Shutdown(sd);
        SAFE_RELEASE(sd);
    }
}

/* ------------------------------------------------------------------------ */
/* Colour conversion, BT.601 limited range                                   */

static inline unsigned char clip8(int v) { return (unsigned char)(v < 0 ? 0 : (v > 255 ? 255 : v)); }

void mxpyrd_bgra_to_nv12(const unsigned char *src, int stride, int sw, int sh,
                        unsigned char *dst, int dw, int dh) {
    unsigned char *yp = dst;
    unsigned char *uvp = dst + (size_t)dw * dh;
    for (int y = 0; y < dh; y += 2) {
        int sy0 = y < sh ? y : sh - 1;
        int sy1 = y + 1 < sh ? y + 1 : sh - 1;
        const unsigned char *r0 = src + (size_t)sy0 * stride;
        const unsigned char *r1 = src + (size_t)sy1 * stride;
        unsigned char *y0 = yp + (size_t)y * dw;
        unsigned char *y1 = y0 + dw;
        unsigned char *uv = uvp + (size_t)(y / 2) * dw;
        for (int x = 0; x < dw; x += 2) {
            int sx0 = x < sw ? x : sw - 1;
            int sx1 = x + 1 < sw ? x + 1 : sw - 1;
            const unsigned char *a = r0 + sx0 * 4, *b = r0 + sx1 * 4;
            const unsigned char *c = r1 + sx0 * 4, *d = r1 + sx1 * 4;
            y0[x] = (unsigned char)(((66 * a[2] + 129 * a[1] + 25 * a[0] + 128) >> 8) + 16);
            y0[x + 1] = (unsigned char)(((66 * b[2] + 129 * b[1] + 25 * b[0] + 128) >> 8) + 16);
            y1[x] = (unsigned char)(((66 * c[2] + 129 * c[1] + 25 * c[0] + 128) >> 8) + 16);
            y1[x + 1] = (unsigned char)(((66 * d[2] + 129 * d[1] + 25 * d[0] + 128) >> 8) + 16);
            int r = a[2] + b[2] + c[2] + d[2];
            int g = a[1] + b[1] + c[1] + d[1];
            int bl = a[0] + b[0] + c[0] + d[0];
            uv[x] = clip8(((-38 * r - 74 * g + 112 * bl + 512) >> 10) + 128);
            uv[x + 1] = clip8(((112 * r - 94 * g - 18 * bl + 512) >> 10) + 128);
        }
    }
}

void mxpyrd_nv12_to_bgra(const unsigned char *yplane, const unsigned char *uvplane,
                        int pitch, unsigned char *dst, int dst_stride, int w, int h) {
    for (int y = 0; y < h; y++) {
        const unsigned char *yr = yplane + (size_t)y * pitch;
        const unsigned char *uvr = uvplane + (size_t)(y / 2) * pitch;
        unsigned char *o = dst + (size_t)y * dst_stride;
        for (int x = 0; x < w; x++) {
            int c = 298 * (yr[x] - 16);
            int d = uvr[x & ~1] - 128;
            int e = uvr[(x & ~1) + 1] - 128;
            o[0] = clip8((c + 516 * d + 128) >> 8);
            o[1] = clip8((c - 100 * d - 208 * e + 128) >> 8);
            o[2] = clip8((c + 409 * e + 128) >> 8);
            o[3] = 255;
            o += 4;
        }
    }
}

/* ------------------------------------------------------------------------ */
/* IMFAsyncCallback for asynchronous (hardware) MFT events                   */

typedef struct EventSink {
    IMFAsyncCallbackVtbl *lpVtbl;
    LONG refs;
    CRITICAL_SECTION lock;
    HANDLE signal;
    IMFMediaEventGenerator *gen; /* released when the stream of events ends */
    int need_input;
    int have_output;
    int failed;
    int stopped;
} EventSink;

static HRESULT STDMETHODCALLTYPE es_QueryInterface(IMFAsyncCallback *This, REFIID riid, void **ppv) {
    if (IsEqualGUID(riid, &L_IID_IUnknown) || IsEqualGUID(riid, &L_IID_IMFAsyncCallback)) {
        *ppv = This;
        This->lpVtbl->AddRef(This);
        return S_OK;
    }
    *ppv = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE es_AddRef(IMFAsyncCallback *This) {
    return (ULONG)InterlockedIncrement(&((EventSink *)This)->refs);
}

static ULONG STDMETHODCALLTYPE es_Release(IMFAsyncCallback *This) {
    EventSink *s = (EventSink *)This;
    LONG n = InterlockedDecrement(&s->refs);
    if (n == 0) {
        SAFE_RELEASE(s->gen);
        CloseHandle(s->signal);
        DeleteCriticalSection(&s->lock);
        free(s);
    }
    return (ULONG)n;
}

static HRESULT STDMETHODCALLTYPE es_GetParameters(IMFAsyncCallback *This, DWORD *flags, DWORD *queue) {
    (void)This;
    (void)flags;
    (void)queue;
    return E_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE es_Invoke(IMFAsyncCallback *This, IMFAsyncResult *result) {
    EventSink *s = (EventSink *)This;
    IMFMediaEvent *ev = NULL;
    IMFMediaEventGenerator *gen = NULL;

    EnterCriticalSection(&s->lock);
    gen = s->gen;
    LeaveCriticalSection(&s->lock);
    if (gen == NULL) {
        return S_OK;
    }
    HRESULT hr = IMFMediaEventGenerator_EndGetEvent(gen, result, &ev);
    int again = 0;
    EnterCriticalSection(&s->lock);
    if (FAILED(hr)) {
        /* MF_E_SHUTDOWN after IMFShutdown: the event stream is over. */
        s->stopped = 1;
        if (hr != MF_E_SHUTDOWN) {
            s->failed = 1;
        }
    } else {
        MediaEventType type = 0;
        HRESULT status = S_OK;
        IMFMediaEvent_GetType(ev, &type);
        IMFMediaEvent_GetStatus(ev, &status);
        if (type == L_METransformNeedInput) {
            s->need_input++;
        } else if (type == L_METransformHaveOutput) {
            s->have_output++;
        } else if (type == L_MEError || FAILED(status)) {
            s->failed = 1;
        }
        again = !s->stopped;
    }
    if (!again) {
        SAFE_RELEASE(s->gen);
    }
    LeaveCriticalSection(&s->lock);
    SAFE_RELEASE(ev);
    if (again && FAILED(IMFMediaEventGenerator_BeginGetEvent(gen, (IMFAsyncCallback *)s, NULL))) {
        EnterCriticalSection(&s->lock);
        s->failed = 1;
        s->stopped = 1;
        SAFE_RELEASE(s->gen);
        LeaveCriticalSection(&s->lock);
    }
    SetEvent(s->signal);
    return S_OK;
}

static IMFAsyncCallbackVtbl es_vtbl = {
    es_QueryInterface, es_AddRef, es_Release, es_GetParameters, es_Invoke,
};

static EventSink *event_sink_start(IMFMediaEventGenerator *gen) {
    EventSink *s = (EventSink *)calloc(1, sizeof(EventSink));
    if (s == NULL) {
        return NULL;
    }
    s->lpVtbl = &es_vtbl;
    s->refs = 1;
    InitializeCriticalSection(&s->lock);
    s->signal = CreateEventW(NULL, FALSE, FALSE, NULL);
    s->gen = gen;
    IMFMediaEventGenerator_AddRef(gen);
    if (s->signal == NULL ||
        FAILED(IMFMediaEventGenerator_BeginGetEvent(gen, (IMFAsyncCallback *)s, NULL))) {
        es_Release((IMFAsyncCallback *)s);
        return NULL;
    }
    return s;
}

static void event_sink_stop(EventSink *s) {
    if (s == NULL) {
        return;
    }
    EnterCriticalSection(&s->lock);
    s->stopped = 1;
    LeaveCriticalSection(&s->lock);
    es_Release((IMFAsyncCallback *)s);
}

/* ------------------------------------------------------------------------ */
/* Encoder                                                                   */

struct MxpyrdEnc {
    IMFTransform *mft;
    ICodecAPI *api;
    EventSink *events; /* asynchronous MFTs only */
    int codec, width, height, fps, kbps, allow_hw;
    int hw, async;
    int unexpected; /* E_UNEXPECTED from ProcessOutput in a row (async) */
    DWORD in_id, out_id;
    int provides;
    DWORD out_cb;
    IMFSample *out_sample;
    int can_force_key;
    int frames;
    unsigned char *nv12;
    int have_picture;
    unsigned char *out;
    int out_len, out_cap, out_key;
    unsigned char *seq;
    int seq_len;
    char name[160];
};

static void enc_release_mft(MxpyrdEnc *e) {
    if (e->events != NULL) {
        shutdown_mft(e->mft);
        event_sink_stop(e->events);
        e->events = NULL;
    } else if (e->async) {
        shutdown_mft(e->mft);
    }
    SAFE_RELEASE(e->out_sample);
    SAFE_RELEASE(e->api);
    SAFE_RELEASE(e->mft);
    free(e->seq);
    e->seq = NULL;
    e->seq_len = 0;
    e->async = 0;
}

static void enc_read_seq_header(MxpyrdEnc *e) {
    IMFMediaType *t = NULL;
    free(e->seq);
    e->seq = NULL;
    e->seq_len = 0;
    if (FAILED(IMFTransform_GetOutputCurrentType(e->mft, e->out_id, &t))) {
        return;
    }
    UINT32 size = 0;
    if (SUCCEEDED(IMFMediaType_GetBlobSize(t, &L_MF_MT_MPEG_SEQUENCE_HEADER, &size)) && size > 0 && size < (1 << 16)) {
        e->seq = (unsigned char *)malloc(size);
        if (e->seq != NULL && SUCCEEDED(IMFMediaType_GetBlob(t, &L_MF_MT_MPEG_SEQUENCE_HEADER, e->seq, size, NULL))) {
            e->seq_len = (int)size;
        } else {
            free(e->seq);
            e->seq = NULL;
        }
    }
    SAFE_RELEASE(t);
}

static int enc_stream_info(MxpyrdEnc *e) {
    MFT_OUTPUT_STREAM_INFO info;
    memset(&info, 0, sizeof(info));
    if (FAILED(IMFTransform_GetOutputStreamInfo(e->mft, e->out_id, &info))) {
        return 0;
    }
    e->provides = (info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES)) != 0;
    e->out_cb = info.cbSize;
    SAFE_RELEASE(e->out_sample);
    if (!e->provides) {
        DWORD cb = e->out_cb;
        DWORD minimum = (DWORD)e->width * (DWORD)e->height * 2;
        if (cb < minimum) {
            cb = minimum;
        }
        e->out_sample = make_empty_sample(cb);
        if (e->out_sample == NULL) {
            return 0;
        }
    }
    return 1;
}

static HRESULT enc_set_output_type(MxpyrdEnc *e, int profile) {
    IMFMediaType *t = NULL;
    HRESULT hr = mf.CreateMediaType(&t);
    if (FAILED(hr)) {
        return hr;
    }
    IMFMediaType_SetGUID(t, &L_MF_MT_MAJOR_TYPE, &L_MFMediaType_Video);
    IMFMediaType_SetGUID(t, &L_MF_MT_SUBTYPE, subtype_for(e->codec));
    IMFMediaType_SetUINT32(t, &L_MF_MT_AVG_BITRATE, (UINT32)e->kbps * 1000);
    IMFMediaType_SetUINT64(t, &L_MF_MT_FRAME_SIZE, pack2((UINT32)e->width, (UINT32)e->height));
    IMFMediaType_SetUINT64(t, &L_MF_MT_FRAME_RATE, pack2((UINT32)e->fps, 1));
    IMFMediaType_SetUINT64(t, &L_MF_MT_PIXEL_ASPECT_RATIO, pack2(1, 1));
    IMFMediaType_SetUINT32(t, &L_MF_MT_INTERLACE_MODE, L_MFVideoInterlace_Progressive);
    if (profile > 0) {
        IMFMediaType_SetUINT32(t, &L_MF_MT_MPEG2_PROFILE, (UINT32)profile);
    }
    hr = IMFTransform_SetOutputType(e->mft, e->out_id, t, 0);
    SAFE_RELEASE(t);
    return hr;
}

static void set_video_input_attrs(IMFMediaType *t, MxpyrdEnc *e) {
    IMFMediaType_SetUINT64(t, &L_MF_MT_FRAME_SIZE, pack2((UINT32)e->width, (UINT32)e->height));
    IMFMediaType_SetUINT64(t, &L_MF_MT_FRAME_RATE, pack2((UINT32)e->fps, 1));
    IMFMediaType_SetUINT64(t, &L_MF_MT_PIXEL_ASPECT_RATIO, pack2(1, 1));
    IMFMediaType_SetUINT32(t, &L_MF_MT_INTERLACE_MODE, L_MFVideoInterlace_Progressive);
    IMFMediaType_SetUINT32(t, &L_MF_MT_VIDEO_NOMINAL_RANGE, L_MFNominalRange_16_235);
    IMFMediaType_SetUINT32(t, &L_MF_MT_YUV_MATRIX, L_MFVideoTransferMatrix_BT601);
}

static HRESULT enc_set_input_type(MxpyrdEnc *e) {
    HRESULT hr;
    /* Prefer the encoder's own NV12 type, which carries any attribute the
     * transform insists on; fall back to a type built from scratch. */
    for (DWORD i = 0; i < 64; i++) {
        IMFMediaType *t = NULL;
        hr = IMFTransform_GetInputAvailableType(e->mft, e->in_id, i, &t);
        if (FAILED(hr)) {
            break;
        }
        GUID sub;
        if (SUCCEEDED(IMFMediaType_GetGUID(t, &L_MF_MT_SUBTYPE, &sub)) && IsEqualGUID(&sub, &L_MFVideoFormat_NV12)) {
            set_video_input_attrs(t, e);
            hr = IMFTransform_SetInputType(e->mft, e->in_id, t, 0);
            SAFE_RELEASE(t);
            if (SUCCEEDED(hr)) {
                return hr;
            }
            break;
        }
        SAFE_RELEASE(t);
    }
    IMFMediaType *t = NULL;
    hr = mf.CreateMediaType(&t);
    if (FAILED(hr)) {
        return hr;
    }
    IMFMediaType_SetGUID(t, &L_MF_MT_MAJOR_TYPE, &L_MFMediaType_Video);
    IMFMediaType_SetGUID(t, &L_MF_MT_SUBTYPE, &L_MFVideoFormat_NV12);
    set_video_input_attrs(t, e);
    hr = IMFTransform_SetInputType(e->mft, e->in_id, t, 0);
    SAFE_RELEASE(t);
    return hr;
}

static void enc_apply_codecapi(MxpyrdEnc *e) {
    codecapi_set_u32(e->api, &L_CODECAPI_AVEncCommonRateControlMode, L_RC_CBR);
    codecapi_set_u32(e->api, &L_CODECAPI_AVEncCommonMeanBitRate, (UINT32)e->kbps * 1000);
    codecapi_set_bool(e->api, &L_CODECAPI_AVLowLatencyMode, 1);
    codecapi_set_u32(e->api, &L_CODECAPI_AVEncMPVDefaultBPictureCount, 0);
    /* Long GOP: IDR frames are requested on demand; one a few minutes keeps
     * a damaged stream from lasting forever. */
    UINT32 gop = (UINT32)e->fps * 300;
    if (gop > 65535) {
        gop = 65535;
    }
    codecapi_set_u32(e->api, &L_CODECAPI_AVEncMPVGOPSize, gop);
}

/* Configures an activated transform. Returns 1 on success. */
static int enc_configure(MxpyrdEnc *e, char *err, int cap) {
    IMFAttributes *attrs = NULL;
    HRESULT hr;

    e->async = 0;
    e->unexpected = 0;
    if (SUCCEEDED(IMFTransform_GetAttributes(e->mft, &attrs)) && attrs != NULL) {
        UINT32 async = 0;
        if (SUCCEEDED(IMFAttributes_GetUINT32(attrs, &L_MF_TRANSFORM_ASYNC, &async)) && async) {
            if (FAILED(IMFAttributes_SetUINT32(attrs, &L_MF_TRANSFORM_ASYNC_UNLOCK, TRUE))) {
                SAFE_RELEASE(attrs);
                set_err(err, cap, "无法解锁异步 MFT");
                return 0;
            }
            e->async = 1;
        }
        IMFAttributes_SetUINT32(attrs, &L_MF_LOW_LATENCY, TRUE);
        SAFE_RELEASE(attrs);
    }

    get_stream_ids(e->mft, &e->in_id, &e->out_id);
    if (FAILED(IMFTransform_QueryInterface(e->mft, &L_IID_ICodecAPI, (void **)&e->api))) {
        e->api = NULL;
    }
    enc_apply_codecapi(e);

    int profiles[3];
    int np = 0;
    if (e->codec == MXPYRD_CODEC_H265) {
        profiles[np++] = L_HEVC_PROFILE_MAIN;
    } else {
        profiles[np++] = L_H264_PROFILE_MAIN;
        profiles[np++] = L_H264_PROFILE_BASE;
    }
    profiles[np++] = 0;
    hr = E_FAIL;
    for (int i = 0; i < np && FAILED(hr); i++) {
        hr = enc_set_output_type(e, profiles[i]);
    }
    if (FAILED(hr)) {
        set_err(err, cap, "设置输出格式失败 (0x%08lx)", (unsigned long)hr);
        return 0;
    }
    hr = enc_set_input_type(e);
    if (FAILED(hr)) {
        set_err(err, cap, "设置 NV12 输入格式失败 (0x%08lx)", (unsigned long)hr);
        return 0;
    }
    /* Some encoders only take the bitrate once the types are set. */
    codecapi_set_u32(e->api, &L_CODECAPI_AVEncCommonMeanBitRate, (UINT32)e->kbps * 1000);
    e->can_force_key = e->api != NULL && ICodecAPI_IsSupported(e->api, &L_CODECAPI_AVEncVideoForceKeyFrame) == S_OK;

    if (!enc_stream_info(e)) {
        set_err(err, cap, "无法获取输出缓冲区信息");
        return 0;
    }
    enc_read_seq_header(e);

    if (e->async) {
        IMFMediaEventGenerator *gen = NULL;
        if (FAILED(IMFTransform_QueryInterface(e->mft, &L_IID_IMFMediaEventGenerator, (void **)&gen))) {
            set_err(err, cap, "异步 MFT 不支持事件");
            return 0;
        }
        e->events = event_sink_start(gen);
        SAFE_RELEASE(gen);
        if (e->events == NULL) {
            set_err(err, cap, "无法订阅异步 MFT 事件");
            return 0;
        }
    }
    IMFTransform_ProcessMessage(e->mft, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
    hr = IMFTransform_ProcessMessage(e->mft, MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    if (FAILED(hr)) {
        set_err(err, cap, "启动编码流失败 (0x%08lx)", (unsigned long)hr);
        return 0;
    }
    return 1;
}

static int try_activate(MxpyrdEnc *e, IMFActivate *act, int hw, char *err, int cap) {
    if (FAILED(IMFActivate_ActivateObject(act, &L_IID_IMFTransform, (void **)&e->mft))) {
        e->mft = NULL;
        set_err(err, cap, "无法激活编码器");
        return 0;
    }
    activate_name(act, e->name, sizeof(e->name));
    e->hw = hw;
    if (enc_configure(e, err, cap)) {
        return 1;
    }
    enc_release_mft(e);
    IMFActivate_ShutdownObject(act);
    return 0;
}

static int enc_open(MxpyrdEnc *e, char *err, int cap) {
    MFT_REGISTER_TYPE_INFO out_info = {L_MFMediaType_Video, *subtype_for(e->codec)};
    IMFActivate **acts = NULL;
    UINT32 n = 0;
    char last[200] = "没有找到编码器";

    if (e->allow_hw &&
        SUCCEEDED(mf.TEnumEx(L_MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                             NULL, &out_info, &acts, &n))) {
        for (UINT32 i = 0; i < n; i++) {
            if (try_activate(e, acts[i], 1, last, sizeof(last))) {
                free_activates(acts, n);
                return 1;
            }
        }
        free_activates(acts, n);
        acts = NULL;
        n = 0;
    }

    if (e->codec == MXPYRD_CODEC_H264) {
        if (SUCCEEDED(CoCreateInstance(&L_CLSID_CMSH264EncoderMFT, NULL, CLSCTX_INPROC_SERVER, &L_IID_IMFTransform,
                                       (void **)&e->mft))) {
            snprintf(e->name, sizeof(e->name), "Microsoft H.264 Encoder MFT");
            e->hw = 0;
            if (enc_configure(e, last, sizeof(last))) {
                return 1;
            }
            enc_release_mft(e);
        }
    }

    if (SUCCEEDED(mf.TEnumEx(L_MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, NULL,
                             &out_info, &acts, &n))) {
        for (UINT32 i = 0; i < n; i++) {
            if (try_activate(e, acts[i], 0, last, sizeof(last))) {
                free_activates(acts, n);
                return 1;
            }
        }
        free_activates(acts, n);
    }
    set_err(err, cap, "%s", last);
    return 0;
}

MxpyrdEnc *mxpyrd_enc_create(int codec, int width, int height, int fps, int kbps, int allow_hw, char *err, int cap) {
    if (mf.state != 1) {
        set_err(err, cap, "Media Foundation 未初始化");
        return NULL;
    }
    if (width <= 0 || height <= 0 || (width & 1) || (height & 1)) {
        set_err(err, cap, "编码尺寸无效 %dx%d", width, height);
        return NULL;
    }
    MxpyrdEnc *e = (MxpyrdEnc *)calloc(1, sizeof(MxpyrdEnc));
    if (e == NULL) {
        set_err(err, cap, "内存不足");
        return NULL;
    }
    e->codec = codec;
    e->width = width;
    e->height = height;
    e->fps = fps > 0 ? fps : 30;
    e->kbps = kbps > 0 ? kbps : 2000;
    e->allow_hw = allow_hw;
    e->nv12 = (unsigned char *)malloc((size_t)width * height * 3 / 2);
    if (e->nv12 == NULL || !enc_open(e, err, cap)) {
        free(e->nv12);
        free(e);
        return NULL;
    }
    return e;
}

void mxpyrd_enc_info(MxpyrdEnc *e, char *name, int cap, int *hw) {
    snprintf(name, (size_t)cap, "%s", e->name);
    *hw = e->hw;
}

static int has_param_sets(MxpyrdEnc *e, const unsigned char *p, int n) {
    for (int i = 0; i + 3 < n; i++) {
        if (p[i] == 0 && p[i + 1] == 0 && p[i + 2] == 1) {
            int t = e->codec == MXPYRD_CODEC_H265 ? (p[i + 3] >> 1) & 0x3f : p[i + 3] & 0x1f;
            if ((e->codec == MXPYRD_CODEC_H265 && (t == 32 || t == 33)) || (e->codec != MXPYRD_CODEC_H265 && t == 7)) {
                return 1;
            }
            i += 2;
        }
    }
    return 0;
}

static int has_idr(MxpyrdEnc *e, const unsigned char *p, int n) {
    for (int i = 0; i + 3 < n; i++) {
        if (p[i] == 0 && p[i + 1] == 0 && p[i + 2] == 1) {
            int t = e->codec == MXPYRD_CODEC_H265 ? (p[i + 3] >> 1) & 0x3f : p[i + 3] & 0x1f;
            if ((e->codec == MXPYRD_CODEC_H265 && t >= 16 && t <= 21) || (e->codec != MXPYRD_CODEC_H265 && t == 5)) {
                return 1;
            }
            i += 2;
        }
    }
    return 0;
}

static int out_append(MxpyrdEnc *e, const unsigned char *p, int n) {
    if (e->out_len + n > e->out_cap) {
        int nc = (e->out_len + n) * 2;
        unsigned char *np = (unsigned char *)realloc(e->out, (size_t)nc);
        if (np == NULL) {
            return 0;
        }
        e->out = np;
        e->out_cap = nc;
    }
    memcpy(e->out + e->out_len, p, (size_t)n);
    e->out_len += n;
    return 1;
}

static int enc_take_sample(MxpyrdEnc *e, IMFSample *s) {
    IMFMediaBuffer *buf = NULL;
    BYTE *p = NULL;
    DWORD len = 0;
    UINT32 clean = 0;
    if (FAILED(IMFSample_ConvertToContiguousBuffer(s, &buf))) {
        return 0;
    }
    if (FAILED(IMFMediaBuffer_Lock(buf, &p, NULL, &len))) {
        SAFE_RELEASE(buf);
        return 0;
    }
    int ok = 1;
    if (len > 0) {
        int key = 0;
        if (SUCCEEDED(IMFSample_GetUINT32(s, &L_MFSampleExtension_CleanPoint, &clean))) {
            key = clean != 0;
        }
        if (!key) {
            key = has_idr(e, p, (int)len);
        }
        /* An IDR without SPS/PPS in band cannot start a decoder. */
        if (key && e->seq_len > 0 && !has_param_sets(e, p, (int)len)) {
            ok = out_append(e, e->seq, e->seq_len);
        }
        ok = ok && out_append(e, p, (int)len);
        e->out_key |= key;
    }
    IMFMediaBuffer_Unlock(buf);
    SAFE_RELEASE(buf);
    return ok;
}

/* One ProcessOutput call: 1 output taken, 2 stream change handled, 0 needs
 * more input, -1 error. */
static int enc_pull(MxpyrdEnc *e, char *err, int cap) {
    MFT_OUTPUT_DATA_BUFFER ob;
    DWORD status = 0;
    memset(&ob, 0, sizeof(ob));
    ob.dwStreamID = e->out_id;
    if (!e->provides) {
        reset_sample(e->out_sample);
        ob.pSample = e->out_sample;
    }
    HRESULT hr = IMFTransform_ProcessOutput(e->mft, 0, 1, &ob, &status);
    SAFE_RELEASE(ob.pEvents);
    if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) {
        return 0;
    }
    if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
        IMFMediaType *t = NULL;
        if (e->provides) {
            SAFE_RELEASE(ob.pSample);
        }
        if (SUCCEEDED(IMFTransform_GetOutputAvailableType(e->mft, e->out_id, 0, &t))) {
            IMFTransform_SetOutputType(e->mft, e->out_id, t, 0);
            SAFE_RELEASE(t);
        }
        if (!enc_stream_info(e)) {
            set_err(err, cap, "编码器输出格式变化后无法继续");
            return -1;
        }
        enc_read_seq_header(e);
        return 2;
    }
    if (FAILED(hr)) {
        if (e->provides) {
            SAFE_RELEASE(ob.pSample);
        }
        set_err(err, cap, "ProcessOutput 失败 (0x%08lx)", (unsigned long)hr);
        /* Asynchronous hardware MFTs (Intel Quick Sync) answer E_UNEXPECTED
         * when asked for an output that is not ready; the caller decides
         * whether that is fatal. */
        return (e->async && hr == E_UNEXPECTED) ? -2 : -1;
    }
    int ok = ob.pSample != NULL && enc_take_sample(e, ob.pSample);
    if (e->provides) {
        SAFE_RELEASE(ob.pSample);
    }
    if (!ok) {
        set_err(err, cap, "读取编码输出失败");
        return -1;
    }
    return 1;
}

/* Collects the outputs announced by METransformHaveOutput events. */
static int enc_async_pump(MxpyrdEnc *e, char *err, int cap) {
    EventSink *s = e->events;
    EnterCriticalSection(&s->lock);
    int outputs = s->have_output;
    int failed = s->failed;
    s->have_output = 0;
    LeaveCriticalSection(&s->lock);
    if (failed) {
        set_err(err, cap, "硬件编码器报告错误");
        return -1;
    }
    /* One ProcessOutput per METransformHaveOutput event, as FFmpeg's
     * mfenc does. After MF_E_TRANSFORM_STREAM_CHANGE the output type is
     * renegotiated and the MFT announces the pending output with a new
     * event; asking again right away is what Intel Quick Sync answered with
     * E_UNEXPECTED (0x8000ffff). */
    for (int i = 0; i < outputs; i++) {
        int r = enc_pull(e, err, cap);
        if (r == -2) {
            if (++e->unexpected > 30) {
                return -1;
            }
            continue;
        }
        if (r < 0) {
            return -1;
        }
        if (r == 1) {
            e->unexpected = 0;
        }
    }
    return 1;
}

static int enc_async_need_input(MxpyrdEnc *e) {
    EnterCriticalSection(&e->events->lock);
    int n = e->events->need_input;
    LeaveCriticalSection(&e->events->lock);
    return n;
}

static int enc_feed_async(MxpyrdEnc *e, IMFSample *s, char *err, int cap) {
    DWORD start = GetTickCount();
    /* Wait for the transform to ask for input. */
    for (;;) {
        if (enc_async_pump(e, err, cap) < 0) {
            return -1;
        }
        if (enc_async_need_input(e) > 0) {
            break;
        }
        DWORD waited = GetTickCount() - start;
        if (waited >= 1000) {
            set_err(err, cap, "硬件编码器无响应");
            return -1;
        }
        WaitForSingleObject(e->events->signal, 1000 - waited);
    }
    EnterCriticalSection(&e->events->lock);
    e->events->need_input--;
    LeaveCriticalSection(&e->events->lock);
    HRESULT hr = IMFTransform_ProcessInput(e->mft, e->in_id, s, 0);
    if (FAILED(hr)) {
        set_err(err, cap, "ProcessInput 失败 (0x%08lx)", (unsigned long)hr);
        return -1;
    }
    /* Give the hardware a moment to return this frame. */
    start = GetTickCount();
    while (e->out_len == 0) {
        if (enc_async_pump(e, err, cap) < 0) {
            return -1;
        }
        if (e->out_len > 0) {
            break;
        }
        DWORD waited = GetTickCount() - start;
        if (waited >= 60) {
            break;
        }
        WaitForSingleObject(e->events->signal, 60 - waited);
    }
    return 1;
}

static int enc_feed_sync(MxpyrdEnc *e, IMFSample *s, char *err, int cap) {
    HRESULT hr = IMFTransform_ProcessInput(e->mft, e->in_id, s, 0);
    if (hr == MF_E_NOTACCEPTING) {
        for (int guard = 0; guard < 64; guard++) {
            int r = enc_pull(e, err, cap);
            if (r < 0) {
                return -1;
            }
            if (r == 0) {
                break;
            }
        }
        hr = IMFTransform_ProcessInput(e->mft, e->in_id, s, 0);
    }
    if (FAILED(hr)) {
        set_err(err, cap, "ProcessInput 失败 (0x%08lx)", (unsigned long)hr);
        return -1;
    }
    for (int guard = 0; guard < 64; guard++) {
        int r = enc_pull(e, err, cap);
        if (r < 0) {
            return -1;
        }
        if (r == 0) {
            break;
        }
    }
    return 1;
}

int mxpyrd_enc_encode(MxpyrdEnc *e, const unsigned char *bgra, int stride, int src_w, int src_h, int force_key,
                     long long ts, unsigned char **out, int *out_len, int *key, char *err, int cap) {
    *out = NULL;
    *out_len = 0;
    *key = 0;
    if (bgra != NULL) {
        if (src_w <= 0 || src_h <= 0 || src_w > e->width || src_h > e->height) {
            set_err(err, cap, "输入尺寸 %dx%d 与编码器 %dx%d 不符", src_w, src_h, e->width, e->height);
            return -1;
        }
        mxpyrd_bgra_to_nv12(bgra, stride, src_w, src_h, e->nv12, e->width, e->height);
        e->have_picture = 1;
    } else if (!e->have_picture) {
        return 0;
    }

    if (force_key && e->frames > 0) {
        if (e->can_force_key) {
            codecapi_set_u32(e->api, &L_CODECAPI_AVEncVideoForceKeyFrame, 1);
        } else {
            /* No on-demand IDR (Windows 7's encoder): a fresh encoder starts
             * with one. */
            char tmp[200];
            enc_release_mft(e);
            if (!enc_open(e, tmp, sizeof(tmp))) {
                set_err(err, cap, "重建编码器失败：%s", tmp);
                return -1;
            }
            e->frames = 0;
        }
    }

    LONGLONG dur = 10000000LL / e->fps;
    IMFSample *s = make_sample(e->nv12, (DWORD)((size_t)e->width * e->height * 3 / 2), ts, dur);
    if (s == NULL) {
        set_err(err, cap, "无法创建输入样本");
        return -1;
    }
    e->out_len = 0;
    e->out_key = 0;
    int r = e->async ? enc_feed_async(e, s, err, cap) : enc_feed_sync(e, s, err, cap);
    SAFE_RELEASE(s);
    if (r < 0) {
        return -1;
    }
    e->frames++;
    if (e->out_len == 0) {
        return 0;
    }
    *out = e->out;
    *out_len = e->out_len;
    *key = e->out_key;
    return 1;
}

int mxpyrd_enc_set_bitrate(MxpyrdEnc *e, int kbps) {
    if (kbps <= 0) {
        return 0;
    }
    if (FAILED(codecapi_set_u32(e->api, &L_CODECAPI_AVEncCommonMeanBitRate, (UINT32)kbps * 1000))) {
        return 0;
    }
    e->kbps = kbps;
    return 1;
}

void mxpyrd_enc_destroy(MxpyrdEnc *e) {
    if (e == NULL) {
        return;
    }
    if (e->mft != NULL && !e->async) {
        IMFTransform_ProcessMessage(e->mft, MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        IMFTransform_ProcessMessage(e->mft, MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
    }
    enc_release_mft(e);
    free(e->nv12);
    free(e->out);
    free(e);
}

/* ------------------------------------------------------------------------ */
/* Decoder                                                                   */

struct MxpyrdDec {
    IMFTransform *mft;
    int codec, hw;
    DWORD in_id, out_id;
    int provides;
    DWORD out_cb;
    IMFSample *out_sample;
    int out_w, out_h, stride;
    int drain_mode, no_out, frames;
    LONGLONG ts;
    char name[160];
};

static int dec_set_output(MxpyrdDec *d) {
    for (DWORD i = 0; i < 64; i++) {
        IMFMediaType *t = NULL;
        if (FAILED(IMFTransform_GetOutputAvailableType(d->mft, d->out_id, i, &t))) {
            return 0;
        }
        GUID sub;
        if (SUCCEEDED(IMFMediaType_GetGUID(t, &L_MF_MT_SUBTYPE, &sub)) && IsEqualGUID(&sub, &L_MFVideoFormat_NV12)) {
            HRESULT hr = IMFTransform_SetOutputType(d->mft, d->out_id, t, 0);
            if (SUCCEEDED(hr)) {
                UINT64 size = 0;
                UINT32 stride = 0;
                IMFMediaType_GetUINT64(t, &L_MF_MT_FRAME_SIZE, &size);
                d->out_w = (int)(size >> 32);
                d->out_h = (int)(size & 0xffffffff);
                if (SUCCEEDED(IMFMediaType_GetUINT32(t, &L_MF_MT_DEFAULT_STRIDE, &stride)) && (INT32)stride > 0) {
                    d->stride = (int)(INT32)stride;
                } else {
                    d->stride = d->out_w;
                }
            }
            SAFE_RELEASE(t);
            if (FAILED(hr)) {
                return 0;
            }
            break;
        }
        SAFE_RELEASE(t);
    }
    MFT_OUTPUT_STREAM_INFO info;
    memset(&info, 0, sizeof(info));
    if (FAILED(IMFTransform_GetOutputStreamInfo(d->mft, d->out_id, &info))) {
        return 0;
    }
    d->provides = (info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES)) != 0;
    d->out_cb = info.cbSize;
    SAFE_RELEASE(d->out_sample);
    if (!d->provides) {
        DWORD cb = d->out_cb;
        DWORD minimum = (DWORD)(d->stride > 0 ? d->stride : 16) * (DWORD)(d->out_h > 0 ? d->out_h : 16) * 3 / 2;
        if (cb < minimum) {
            cb = minimum;
        }
        d->out_sample = make_empty_sample(cb);
        if (d->out_sample == NULL) {
            return 0;
        }
    }
    return 1;
}

static int dec_configure(MxpyrdDec *d, int width, int height, char *err, int cap) {
    IMFAttributes *attrs = NULL;
    if (SUCCEEDED(IMFTransform_GetAttributes(d->mft, &attrs)) && attrs != NULL) {
        UINT32 async = 0;
        if (SUCCEEDED(IMFAttributes_GetUINT32(attrs, &L_MF_TRANSFORM_ASYNC, &async)) && async) {
            SAFE_RELEASE(attrs);
            set_err(err, cap, "不支持异步解码器");
            return 0;
        }
        IMFAttributes_SetUINT32(attrs, &L_MF_LOW_LATENCY, TRUE);
        SAFE_RELEASE(attrs);
    }
    ICodecAPI *api = NULL;
    if (SUCCEEDED(IMFTransform_QueryInterface(d->mft, &L_IID_ICodecAPI, (void **)&api))) {
        codecapi_set_bool(api, &L_CODECAPI_AVLowLatencyMode, 1);
        SAFE_RELEASE(api);
    }
    get_stream_ids(d->mft, &d->in_id, &d->out_id);

    IMFMediaType *t = NULL;
    HRESULT hr = mf.CreateMediaType(&t);
    if (FAILED(hr)) {
        set_err(err, cap, "无法创建媒体类型");
        return 0;
    }
    IMFMediaType_SetGUID(t, &L_MF_MT_MAJOR_TYPE, &L_MFMediaType_Video);
    IMFMediaType_SetGUID(t, &L_MF_MT_SUBTYPE, subtype_for(d->codec));
    if (width > 0 && height > 0) {
        IMFMediaType_SetUINT64(t, &L_MF_MT_FRAME_SIZE, pack2((UINT32)width, (UINT32)height));
    }
    IMFMediaType_SetUINT64(t, &L_MF_MT_FRAME_RATE, pack2(30, 1));
    IMFMediaType_SetUINT32(t, &L_MF_MT_INTERLACE_MODE, L_MFVideoInterlace_Progressive);
    hr = IMFTransform_SetInputType(d->mft, d->in_id, t, 0);
    SAFE_RELEASE(t);
    if (FAILED(hr)) {
        set_err(err, cap, "设置解码输入格式失败 (0x%08lx)", (unsigned long)hr);
        return 0;
    }
    if (!dec_set_output(d)) {
        set_err(err, cap, "解码器不支持 NV12 输出");
        return 0;
    }
    IMFTransform_ProcessMessage(d->mft, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
    IMFTransform_ProcessMessage(d->mft, MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    return 1;
}

static void dec_release_mft(MxpyrdDec *d) {
    SAFE_RELEASE(d->out_sample);
    SAFE_RELEASE(d->mft);
}

MxpyrdDec *mxpyrd_dec_create(int codec, int width, int height, char *err, int cap) {
    if (mf.state != 1) {
        set_err(err, cap, "Media Foundation 未初始化");
        return NULL;
    }
    MxpyrdDec *d = (MxpyrdDec *)calloc(1, sizeof(MxpyrdDec));
    if (d == NULL) {
        set_err(err, cap, "内存不足");
        return NULL;
    }
    d->codec = codec;
    char last[200] = "没有找到解码器";

    if (codec == MXPYRD_CODEC_H264 &&
        SUCCEEDED(CoCreateInstance(&L_CLSID_CMSH264DecoderMFT, NULL, CLSCTX_INPROC_SERVER, &L_IID_IMFTransform,
                                   (void **)&d->mft))) {
        snprintf(d->name, sizeof(d->name), "Microsoft H264 Video Decoder MFT");
        if (dec_configure(d, width, height, last, sizeof(last))) {
            return d;
        }
        dec_release_mft(d);
    }

    MFT_REGISTER_TYPE_INFO in_info = {L_MFMediaType_Video, *subtype_for(codec)};
    IMFActivate **acts = NULL;
    UINT32 n = 0;
    if (SUCCEEDED(mf.TEnumEx(L_MFT_CATEGORY_VIDEO_DECODER,
                             MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER, &in_info,
                             NULL, &acts, &n))) {
        for (UINT32 i = 0; i < n; i++) {
            if (FAILED(IMFActivate_ActivateObject(acts[i], &L_IID_IMFTransform, (void **)&d->mft))) {
                d->mft = NULL;
                continue;
            }
            activate_name(acts[i], d->name, sizeof(d->name));
            if (dec_configure(d, width, height, last, sizeof(last))) {
                free_activates(acts, n);
                return d;
            }
            dec_release_mft(d);
            IMFActivate_ShutdownObject(acts[i]);
        }
        free_activates(acts, n);
    }
    set_err(err, cap, "%s", last);
    free(d);
    return NULL;
}

void mxpyrd_dec_info(MxpyrdDec *d, char *name, int cap, int *hw) {
    snprintf(name, (size_t)cap, "%s", d->name);
    *hw = d->hw;
}

int mxpyrd_dec_drain_mode(MxpyrdDec *d) { return d->drain_mode; }

void mxpyrd_dec_describe(MxpyrdDec *d, char *buf, int cap) {
    snprintf(buf, (size_t)cap, "NV12 %dx%d，行宽 %d，%s，输出缓冲 %lu 字节", d->out_w, d->out_h, d->stride,
             d->provides ? "解码器分配样本" : "程序分配样本", (unsigned long)d->out_cb);
}

void mxpyrd_enc_describe(MxpyrdEnc *e, char *buf, int cap) {
    snprintf(buf, (size_t)cap, "%dx%d，%s，%s，按需关键帧 %s，参数集 %d 字节", e->width, e->height,
             e->async ? "异步 MFT" : "同步 MFT", e->provides ? "编码器分配样本" : "程序分配样本",
             e->can_force_key ? "支持" : "不支持（改为重建编码器）", e->seq_len);
}

static int dec_emit(MxpyrdDec *d, IMFSample *s, unsigned char *dst, int dst_stride, int dst_w, int dst_h) {
    IMFMediaBuffer *buf = NULL;
    IMF2DBuffer *b2 = NULL;
    BYTE *p = NULL;
    LONG pitch = 0;
    DWORD len = 0;
    int ok = 0;
    int w = dst_w < d->out_w ? dst_w : d->out_w;
    int h = dst_h < d->out_h ? dst_h : d->out_h;
    if (w <= 0 || h <= 0) {
        return 0;
    }
    if (FAILED(IMFSample_GetBufferByIndex(s, 0, &buf))) {
        return 0;
    }
    if (SUCCEEDED(IMFMediaBuffer_QueryInterface(buf, &L_IID_IMF2DBuffer, (void **)&b2)) &&
        SUCCEEDED(IMF2DBuffer_Lock2D(b2, &p, &pitch))) {
        if (pitch > 0) {
            mxpyrd_nv12_to_bgra(p, p + (size_t)pitch * d->out_h, (int)pitch, dst, dst_stride, w, h);
            ok = 1;
        }
        IMF2DBuffer_Unlock2D(b2);
    } else if (SUCCEEDED(IMFMediaBuffer_Lock(buf, &p, NULL, &len))) {
        size_t need = (size_t)d->stride * d->out_h * 3 / 2;
        if (len >= need) {
            mxpyrd_nv12_to_bgra(p, p + (size_t)d->stride * d->out_h, d->stride, dst, dst_stride, w, h);
            ok = 1;
        }
        IMFMediaBuffer_Unlock(buf);
    }
    SAFE_RELEASE(b2);
    SAFE_RELEASE(buf);
    return ok;
}

/* Pulls every pending picture; returns the number written, -1 on error. */
static int dec_pull_all(MxpyrdDec *d, unsigned char *dst, int dst_stride, int dst_w, int dst_h, char *err, int cap) {
    int got = 0;
    for (int guard = 0; guard < 32; guard++) {
        MFT_OUTPUT_DATA_BUFFER ob;
        DWORD status = 0;
        memset(&ob, 0, sizeof(ob));
        ob.dwStreamID = d->out_id;
        if (!d->provides) {
            reset_sample(d->out_sample);
            ob.pSample = d->out_sample;
        }
        HRESULT hr = IMFTransform_ProcessOutput(d->mft, 0, 1, &ob, &status);
        SAFE_RELEASE(ob.pEvents);
        if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) {
            break;
        }
        if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
            if (d->provides) {
                SAFE_RELEASE(ob.pSample);
            }
            if (!dec_set_output(d)) {
                set_err(err, cap, "解码器输出格式变化后无法继续");
                return -1;
            }
            continue;
        }
        if (FAILED(hr)) {
            if (d->provides) {
                SAFE_RELEASE(ob.pSample);
            }
            set_err(err, cap, "解码 ProcessOutput 失败 (0x%08lx)", (unsigned long)hr);
            return -1;
        }
        if (ob.pSample != NULL && dec_emit(d, ob.pSample, dst, dst_stride, dst_w, dst_h)) {
            got++;
        }
        if (d->provides) {
            SAFE_RELEASE(ob.pSample);
        }
    }
    return got;
}

int mxpyrd_dec_decode(MxpyrdDec *d, const unsigned char *data, int len, unsigned char *dst, int dst_stride, int dst_w,
                     int dst_h, char *err, int cap) {
    if (len <= 0) {
        return 0;
    }
    IMFSample *s = make_sample(data, (DWORD)len, d->ts, 333333);
    d->ts += 333333;
    if (s == NULL) {
        set_err(err, cap, "无法创建解码样本");
        return -1;
    }
    HRESULT hr = IMFTransform_ProcessInput(d->mft, d->in_id, s, 0);
    int got = 0;
    if (hr == MF_E_NOTACCEPTING) {
        int r = dec_pull_all(d, dst, dst_stride, dst_w, dst_h, err, cap);
        if (r < 0) {
            SAFE_RELEASE(s);
            return -1;
        }
        got += r;
        hr = IMFTransform_ProcessInput(d->mft, d->in_id, s, 0);
    }
    SAFE_RELEASE(s);
    if (FAILED(hr)) {
        set_err(err, cap, "解码 ProcessInput 失败 (0x%08lx)", (unsigned long)hr);
        return -1;
    }
    int r = dec_pull_all(d, dst, dst_stride, dst_w, dst_h, err, cap);
    if (r < 0) {
        return -1;
    }
    got += r;
    d->frames++;
    if (got == 0 && !d->drain_mode) {
        /* A decoder that keeps frames despite low-latency mode (Windows 7
         * honours neither MF_LOW_LATENCY nor AVLowLatencyMode): from now on
         * drain it after every access unit. */
        if (++d->no_out >= 2) {
            d->drain_mode = 1;
        }
    } else if (got > 0) {
        d->no_out = 0;
    }
    if (got == 0 && d->drain_mode) {
        IMFTransform_ProcessMessage(d->mft, MFT_MESSAGE_COMMAND_DRAIN, 0);
        r = dec_pull_all(d, dst, dst_stride, dst_w, dst_h, err, cap);
        if (r < 0) {
            return -1;
        }
        got += r;
    }
    return got > 0 ? 1 : 0;
}

void mxpyrd_dec_destroy(MxpyrdDec *d) {
    if (d == NULL) {
        return;
    }
    if (d->mft != NULL) {
        IMFTransform_ProcessMessage(d->mft, MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        IMFTransform_ProcessMessage(d->mft, MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
    }
    dec_release_mft(d);
    free(d);
}

/* ------------------------------------------------------------------------ */
/* Enumeration                                                               */

static int list_append(char *buf, int cap, int *off, const char *kind, int codec, int hw, const char *name) {
    int n = snprintf(buf + *off, (size_t)(cap - *off), "%s\t%d\t%d\t%s\n", kind, codec, hw, name);
    if (n < 0 || *off + n >= cap) {
        return 0;
    }
    *off += n;
    return 1;
}

static int list_category(char *buf, int cap, int *off, int encoder, int codec, UINT32 flags, int hw) {
    MFT_REGISTER_TYPE_INFO info = {L_MFMediaType_Video, *subtype_for(codec)};
    IMFActivate **acts = NULL;
    UINT32 n = 0;
    int count = 0;
    HRESULT hr = encoder ? mf.TEnumEx(L_MFT_CATEGORY_VIDEO_ENCODER, flags, NULL, &info, &acts, &n)
                         : mf.TEnumEx(L_MFT_CATEGORY_VIDEO_DECODER, flags, &info, NULL, &acts, &n);
    if (FAILED(hr)) {
        return 0;
    }
    for (UINT32 i = 0; i < n; i++) {
        char name[160];
        activate_name(acts[i], name, sizeof(name));
        if (list_append(buf, cap, off, encoder ? "enc" : "dec", codec, hw, name)) {
            count++;
        }
    }
    free_activates(acts, n);
    return count;
}

int mxpyrd_mf_list(char *buf, int cap) {
    int off = 0;
    int count = 0;
    if (cap <= 0) {
        return 0;
    }
    buf[0] = '\0';
    if (mf.state != 1) {
        return 0;
    }
    for (int codec = MXPYRD_CODEC_H264; codec <= MXPYRD_CODEC_H265; codec++) {
        count += list_category(buf, cap, &off, 1, codec, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, 1);
        count += list_category(buf, cap, &off, 1, codec, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, 0);
        count += list_category(buf, cap, &off, 0, codec, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, 1);
        count += list_category(buf, cap, &off, 0, codec,
                               MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER, 0);
    }
    return count;
}
