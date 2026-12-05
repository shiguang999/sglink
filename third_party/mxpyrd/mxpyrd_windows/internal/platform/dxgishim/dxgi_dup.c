/*
 * DXGI Desktop Duplication backend for the LAN remote assistance tool.
 *
 * This file is compiled with cgo (mingw-w64 cross compiler) so the D3D11 and
 * DXGI interfaces are validated by the C compiler instead of being hand
 * declared. It only exists on Windows 8 / Server 2012 and later; the Go side
 * falls back to GDI on Windows 7 and on every failure reported here.
 */

#include "dxgi_dup.h"

#include <d3d11.h>
#include <dxgi1_2.h>
#include <stdlib.h>
#include <string.h>

struct MxpyrdDup {
    IDXGIFactory1 *factory;
    IDXGIAdapter1 *adapter;
    IDXGIOutput *output;
    IDXGIOutput1 *output1;
    ID3D11Device *device;
    ID3D11DeviceContext *ctx;
    IDXGIOutputDuplication *dupl;
    ID3D11Texture2D *staging;
    ID3D11Texture2D *gpucopy; /* v1.28: frame kept on the card */
    int gpu;
    int gpu_ready;            /* gpucopy holds the newest frame */
    int width;
    int height;
};

static void set_err(char *err, int cap, const char *msg) {
    if (err == NULL || cap <= 0) {
        return;
    }
    int i = 0;
    while (msg[i] != '\0' && i < cap - 1) {
        err[i] = msg[i];
        i++;
    }
    err[i] = '\0';
}

int mxpyrd_dup_supported(void) {
    OSVERSIONINFOEXW vi;
    memset(&vi, 0, sizeof(vi));
    vi.dwOSVersionInfoSize = sizeof(vi);

    typedef LONG(WINAPI * rtl_get_version_fn)(OSVERSIONINFOEXW *);
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    if (ntdll == NULL) {
        return 0;
    }
    rtl_get_version_fn fn =
        (rtl_get_version_fn)(void *)GetProcAddress(ntdll, "RtlGetVersion");
    if (fn == NULL || fn(&vi) != 0) {
        return 0;
    }
    if (vi.dwMajorVersion > 6) {
        return 1;
    }
    if (vi.dwMajorVersion < 6) {
        return 0;
    }
    return vi.dwMinorVersion >= 2;
}

/* Walks every adapter/output pair and stops at the requested global index. */
static int walk_outputs(int want, IDXGIAdapter1 **out_adapter, IDXGIOutput **out_output) {
    IDXGIFactory1 *factory = NULL;
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory)) || factory == NULL) {
        return 0;
    }

    int index = 0;
    int found = 0;
    IDXGIAdapter1 *keep_adapter = NULL;
    IDXGIOutput *keep_output = NULL;

    for (UINT a = 0; !found; a++) {
        IDXGIAdapter1 *adapter = NULL;
        if (factory->lpVtbl->EnumAdapters1(factory, a, &adapter) != S_OK || adapter == NULL) {
            break;
        }
        for (UINT o = 0;; o++) {
            IDXGIOutput *output = NULL;
            if (adapter->lpVtbl->EnumOutputs(adapter, o, &output) != S_OK || output == NULL) {
                break;
            }
            if (want < 0 || index == want) {
                keep_adapter = adapter;
                keep_output = output;
                found = 1;
                break;
            }
            output->lpVtbl->Release(output);
            index++;
        }
        if (!found) {
            adapter->lpVtbl->Release(adapter);
        }
    }

    factory->lpVtbl->Release(factory);
    if (!found) {
        return 0;
    }
    if (out_adapter != NULL) {
        *out_adapter = keep_adapter;
    } else if (keep_adapter != NULL) {
        keep_adapter->lpVtbl->Release(keep_adapter);
    }
    if (out_output != NULL) {
        *out_output = keep_output;
    } else if (keep_output != NULL) {
        keep_output->lpVtbl->Release(keep_output);
    }
    return 1;
}

int mxpyrd_dup_output_count(void) {
    if (!mxpyrd_dup_supported()) {
        return 0;
    }
    IDXGIFactory1 *factory = NULL;
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory)) || factory == NULL) {
        return 0;
    }
    int count = 0;
    for (UINT a = 0;; a++) {
        IDXGIAdapter1 *adapter = NULL;
        if (factory->lpVtbl->EnumAdapters1(factory, a, &adapter) != S_OK || adapter == NULL) {
            break;
        }
        for (UINT o = 0;; o++) {
            IDXGIOutput *output = NULL;
            if (adapter->lpVtbl->EnumOutputs(adapter, o, &output) != S_OK || output == NULL) {
                break;
            }
            count++;
            output->lpVtbl->Release(output);
        }
        adapter->lpVtbl->Release(adapter);
    }
    factory->lpVtbl->Release(factory);
    return count;
}

int mxpyrd_dup_output_rect(int index, int *left, int *top, int *right, int *bottom) {
    IDXGIOutput *output = NULL;
    if (!walk_outputs(index, NULL, &output) || output == NULL) {
        return 0;
    }
    DXGI_OUTPUT_DESC desc;
    memset(&desc, 0, sizeof(desc));
    HRESULT hr = output->lpVtbl->GetDesc(output, &desc);
    output->lpVtbl->Release(output);
    if (FAILED(hr)) {
        return 0;
    }
    if (left != NULL) {
        *left = desc.DesktopCoordinates.left;
    }
    if (top != NULL) {
        *top = desc.DesktopCoordinates.top;
    }
    if (right != NULL) {
        *right = desc.DesktopCoordinates.right;
    }
    if (bottom != NULL) {
        *bottom = desc.DesktopCoordinates.bottom;
    }
    return 1;
}

MxpyrdDup *mxpyrd_dup_create(int index, char *err, int err_cap) {
    if (!mxpyrd_dup_supported()) {
        set_err(err, err_cap, "Desktop Duplication requires Windows 8 or later");
        return NULL;
    }

    MxpyrdDup *d = (MxpyrdDup *)calloc(1, sizeof(MxpyrdDup));
    if (d == NULL) {
        set_err(err, err_cap, "out of memory");
        return NULL;
    }

    if (!walk_outputs(index, &d->adapter, &d->output)) {
        set_err(err, err_cap, "display output not found");
        mxpyrd_dup_destroy(d);
        return NULL;
    }

    DXGI_OUTPUT_DESC desc;
    memset(&desc, 0, sizeof(desc));
    if (SUCCEEDED(d->output->lpVtbl->GetDesc(d->output, &desc))) {
        d->width = desc.DesktopCoordinates.right - desc.DesktopCoordinates.left;
        d->height = desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top;
    }
    if (d->width <= 0 || d->height <= 0) {
        set_err(err, err_cap, "display output has no valid desktop rectangle");
        mxpyrd_dup_destroy(d);
        return NULL;
    }
    /* A rotated output is duplicated in its landscape orientation, so the
     * viewer would see the desktop sideways. Let GDI capture it instead. */
    if (desc.Rotation != DXGI_MODE_ROTATION_IDENTITY &&
        desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED) {
        set_err(err, err_cap, "rotated display is not supported by the DXGI backend");
        mxpyrd_dup_destroy(d);
        return NULL;
    }

    D3D_FEATURE_LEVEL level;
    memset(&level, 0, sizeof(level));
    /* v1.28: video support lets a texture encoder convert on this device;
     * old drivers without it get the plain device. */
    HRESULT hr = D3D11CreateDevice((IDXGIAdapter *)d->adapter, D3D_DRIVER_TYPE_UNKNOWN, NULL,
                                   D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                                   NULL, 0, D3D11_SDK_VERSION, &d->device, &level, &d->ctx);
    if (FAILED(hr) || d->device == NULL) {
        hr = D3D11CreateDevice((IDXGIAdapter *)d->adapter, D3D_DRIVER_TYPE_UNKNOWN, NULL,
                               D3D11_CREATE_DEVICE_BGRA_SUPPORT, NULL, 0, D3D11_SDK_VERSION,
                               &d->device, &level, &d->ctx);
    }
    if (SUCCEEDED(hr) && d->device != NULL) {
        /* Capture and encoding may run on different threads. */
        ID3D10Multithread *mt = NULL;
        if (SUCCEEDED(d->device->lpVtbl->QueryInterface(d->device, &IID_ID3D10Multithread, (void **)&mt)) && mt) {
            mt->lpVtbl->SetMultithreadProtected(mt, TRUE);
            mt->lpVtbl->Release(mt);
        }
    }
    if (FAILED(hr) || d->device == NULL) {
        set_err(err, err_cap, "D3D11CreateDevice failed");
        mxpyrd_dup_destroy(d);
        return NULL;
    }

    hr = d->output->lpVtbl->QueryInterface(d->output, &IID_IDXGIOutput1, (void **)&d->output1);
    if (FAILED(hr) || d->output1 == NULL) {
        set_err(err, err_cap, "IDXGIOutput1 is not available");
        mxpyrd_dup_destroy(d);
        return NULL;
    }

    hr = d->output1->lpVtbl->DuplicateOutput(d->output1, (IUnknown *)d->device, &d->dupl);
    if (FAILED(hr) || d->dupl == NULL) {
        if (hr == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE) {
            set_err(err, err_cap, "another application is already duplicating this output");
        } else if (hr == E_ACCESSDENIED) {
            set_err(err, err_cap, "access denied (secure desktop is active)");
        } else {
            set_err(err, err_cap, "DuplicateOutput failed");
        }
        mxpyrd_dup_destroy(d);
        return NULL;
    }

    return d;
}

void mxpyrd_dup_destroy(MxpyrdDup *d) {
    if (d == NULL) {
        return;
    }
    if (d->gpucopy != NULL) {
        d->gpucopy->lpVtbl->Release(d->gpucopy);
        d->gpucopy = NULL;
    }
    if (d->staging != NULL) {
        d->staging->lpVtbl->Release(d->staging);
        d->staging = NULL;
    }
    if (d->dupl != NULL) {
        d->dupl->lpVtbl->Release(d->dupl);
        d->dupl = NULL;
    }
    if (d->output1 != NULL) {
        d->output1->lpVtbl->Release(d->output1);
        d->output1 = NULL;
    }
    if (d->ctx != NULL) {
        d->ctx->lpVtbl->Release(d->ctx);
        d->ctx = NULL;
    }
    if (d->device != NULL) {
        d->device->lpVtbl->Release(d->device);
        d->device = NULL;
    }
    if (d->output != NULL) {
        d->output->lpVtbl->Release(d->output);
        d->output = NULL;
    }
    if (d->adapter != NULL) {
        d->adapter->lpVtbl->Release(d->adapter);
        d->adapter = NULL;
    }
    if (d->factory != NULL) {
        d->factory->lpVtbl->Release(d->factory);
        d->factory = NULL;
    }
    free(d);
}

int mxpyrd_dup_size(MxpyrdDup *d, int *w, int *h) {
    if (d == NULL || d->width <= 0 || d->height <= 0) {
        return 0;
    }
    if (w != NULL) {
        *w = d->width;
    }
    if (h != NULL) {
        *h = d->height;
    }
    return 1;
}

/* Makes sure the CPU readable staging texture matches the desktop texture. */
static int ensure_staging(MxpyrdDup *d, const D3D11_TEXTURE2D_DESC *desc) {
    if (d->staging != NULL && d->width == (int)desc->Width && d->height == (int)desc->Height) {
        return 1;
    }
    if (d->staging != NULL) {
        d->staging->lpVtbl->Release(d->staging);
        d->staging = NULL;
    }

    D3D11_TEXTURE2D_DESC sd = *desc;
    sd.Usage = D3D11_USAGE_STAGING;
    sd.BindFlags = 0;
    sd.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    sd.MiscFlags = 0;
    sd.ArraySize = 1;
    sd.MipLevels = 1;
    sd.SampleDesc.Count = 1;
    sd.SampleDesc.Quality = 0;

    if (FAILED(d->device->lpVtbl->CreateTexture2D(d->device, &sd, NULL, &d->staging)) ||
        d->staging == NULL) {
        return 0;
    }
    d->width = (int)desc->Width;
    d->height = (int)desc->Height;
    return 1;
}

void mxpyrd_dup_set_gpu(MxpyrdDup *d, int on) {
    if (d != NULL) {
        d->gpu = on;
    }
}

void *mxpyrd_dup_gpu_texture(MxpyrdDup *d, void **device) {
    if (d == NULL || !d->gpu_ready || d->gpucopy == NULL) {
        if (device) *device = NULL;
        return NULL;
    }
    if (device) *device = d->device;
    return d->gpucopy;
}

static int ensure_gpucopy(MxpyrdDup *d, const D3D11_TEXTURE2D_DESC *desc) {
    if (d->gpucopy != NULL) {
        D3D11_TEXTURE2D_DESC have;
        d->gpucopy->lpVtbl->GetDesc(d->gpucopy, &have);
        if (have.Width == desc->Width && have.Height == desc->Height && have.Format == desc->Format) {
            return 1;
        }
        d->gpucopy->lpVtbl->Release(d->gpucopy);
        d->gpucopy = NULL;
    }
    D3D11_TEXTURE2D_DESC td;
    memset(&td, 0, sizeof(td));
    td.Width = desc->Width;
    td.Height = desc->Height;
    td.MipLevels = 1;
    td.ArraySize = 1;
    td.Format = desc->Format;
    td.SampleDesc.Count = 1;
    td.Usage = D3D11_USAGE_DEFAULT;
    td.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
    return SUCCEEDED(d->device->lpVtbl->CreateTexture2D(d->device, &td, NULL, &d->gpucopy)) && d->gpucopy != NULL;
}

int mxpyrd_dup_capture(MxpyrdDup *d,
                      unsigned char *dst, int dst_cap, int dst_stride,
                      int *out_w, int *out_h,
                      int timeout_ms,
                      RECT *dirty, int dirty_cap, int *dirty_count) {
    if (d == NULL || d->dupl == NULL || (dst == NULL && !d->gpu)) {
        return MXPYRD_DUP_ERROR;
    }

    DXGI_OUTDUPL_FRAME_INFO info;
    memset(&info, 0, sizeof(info));
    IDXGIResource *resource = NULL;

    HRESULT hr = d->dupl->lpVtbl->AcquireNextFrame(d->dupl, (UINT)timeout_ms, &info, &resource);
    if (hr == DXGI_ERROR_WAIT_TIMEOUT) {
        return MXPYRD_DUP_IDLE;
    }
    if (hr == DXGI_ERROR_ACCESS_LOST) {
        return MXPYRD_DUP_LOST;
    }
    if (FAILED(hr)) {
        return MXPYRD_DUP_ERROR;
    }

    int result = MXPYRD_DUP_ERROR;
    ID3D11Texture2D *texture = NULL;

    /* Pointer-only updates carry no pixels; the cursor is streamed on its own
     * channel, so there is nothing to encode. */
    /* Pointer-only updates carry no pixels. The cursor has its own channel, so
     * skip the GPU copy entirely instead of re-reading the desktop texture just
     * because the pointer moved (this is what makes cursor motion cheap). */
    if (info.AccumulatedFrames == 0) {
        result = MXPYRD_DUP_IDLE;
        goto done;
    }

    if (resource == NULL) {
        /* Metadata without a resource is not fatal; retry on the next tick. */
        result = MXPYRD_DUP_IDLE;
        goto done;
    }
    hr = resource->lpVtbl->QueryInterface(resource, &IID_ID3D11Texture2D, (void **)&texture);
    if (FAILED(hr) || texture == NULL) {
        goto done;
    }

    D3D11_TEXTURE2D_DESC desc;
    memset(&desc, 0, sizeof(desc));
    texture->lpVtbl->GetDesc(texture, &desc);
    if (desc.Width == 0 || desc.Height == 0) {
        goto done;
    }
    int w = d->width;
    int h = d->height;
    d->gpu_ready = 0;
    if (d->gpu && desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM && ensure_gpucopy(d, &desc)) {
        /* v1.28: keep the frame on the card for the texture encoder. */
        d->ctx->lpVtbl->CopyResource(d->ctx, (ID3D11Resource *)d->gpucopy, (ID3D11Resource *)texture);
        d->gpu_ready = 1;
    } else {
        if (dst == NULL || !ensure_staging(d, &desc)) {
            goto done;
        }
        if (dst_cap < w * h * 4 || dst_stride < w * 4) {
            goto done;
        }

        d->ctx->lpVtbl->CopyResource(d->ctx, (ID3D11Resource *)d->staging, (ID3D11Resource *)texture);

        D3D11_MAPPED_SUBRESOURCE mapped;
        memset(&mapped, 0, sizeof(mapped));
        hr = d->ctx->lpVtbl->Map(d->ctx, (ID3D11Resource *)d->staging, 0, D3D11_MAP_READ, 0, &mapped);
        if (FAILED(hr) || mapped.pData == NULL) {
            goto done;
        }

        for (int y = 0; y < h; y++) {
            memcpy(dst + (size_t)y * (size_t)dst_stride,
                   (const unsigned char *)mapped.pData + (size_t)y * (size_t)mapped.RowPitch,
                   (size_t)w * 4);
        }
        d->ctx->lpVtbl->Unmap(d->ctx, (ID3D11Resource *)d->staging, 0);
    }

    /* Dirty and move rectangles are not part of the frame info; they are
     * queried separately and stay valid until ReleaseFrame. */
    int n = 0;
    if (dirty != NULL && dirty_cap > 0) {
        UINT need = 0;
        HRESULT dr = d->dupl->lpVtbl->GetFrameDirtyRects(
            d->dupl, (UINT)((size_t)dirty_cap * sizeof(RECT)), dirty, &need);
        if (SUCCEEDED(dr)) {
            n = (int)(need / sizeof(RECT));
            if (n > dirty_cap) {
                n = dirty_cap;
            }
        } else if (dr == DXGI_ERROR_MORE_DATA) {
            /* The rectangle list did not fit: report the whole output so the
             * viewer receives a complete frame instead of a partial one. */
            dirty[0].left = 0;
            dirty[0].top = 0;
            dirty[0].right = w;
            dirty[0].bottom = h;
            n = 1;
        } else {
            /* The driver cannot report dirty rectangles reliably (seen on some
             * virtual / basic display adapters, e.g. Server 2012 VMs). Tell the
             * caller so it can fall back to CPU diffing instead of sending a
             * full frame on every tick. */
            n = -1;
        }

        if (n >= 0 && n < dirty_cap) {
            DXGI_OUTDUPL_MOVE_RECT moves[64];
            UINT need2 = 0;
            HRESULT mr = d->dupl->lpVtbl->GetFrameMoveRects(
                d->dupl, (UINT)sizeof(moves), moves, &need2);
            if (SUCCEEDED(mr)) {
                int count = (int)(need2 / sizeof(DXGI_OUTDUPL_MOVE_RECT));
                if (count > (int)(sizeof(moves) / sizeof(moves[0]))) {
                    count = (int)(sizeof(moves) / sizeof(moves[0]));
                }
                for (int i = 0; i < count && n < dirty_cap; i++) {
                    RECT dr = moves[i].DestinationRect;
                    dirty[n++] = dr;
                    if (n < dirty_cap) {
                        RECT sr;
                        sr.left = moves[i].SourcePoint.x;
                        sr.top = moves[i].SourcePoint.y;
                        sr.right = sr.left + (dr.right - dr.left);
                        sr.bottom = sr.top + (dr.bottom - dr.top);
                        dirty[n++] = sr;
                    }
                }
            }
        }
    }

    if (out_w != NULL) {
        *out_w = w;
    }
    if (out_h != NULL) {
        *out_h = h;
    }
    if (dirty_count != NULL) {
        *dirty_count = n;
    }
    result = MXPYRD_DUP_FRAME;

done:
    if (texture != NULL) {
        texture->lpVtbl->Release(texture);
    }
    if (resource != NULL) {
        resource->lpVtbl->Release(resource);
    }
    d->dupl->lpVtbl->ReleaseFrame(d->dupl);
    return result;
}
