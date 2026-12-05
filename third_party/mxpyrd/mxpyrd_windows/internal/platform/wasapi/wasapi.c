// WASAPI loopback capture and shared-mode render for mxpy_rd's remote sound
// (v1.19). Vista / Windows 7 and later. Every function runs on a thread
// that called lr_com_init (MTA).
#define COBJMACROS
#include <windows.h>
#include <mmreg.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <endpointvolume.h>
#include <string.h>
#include <stdlib.h>
#include "wasapi.h"

// Own GUID copies: no initguid.h, so nothing clashes with other cgo
// packages that define the same symbols.
static const GUID LR_CLSID_MMDeviceEnumerator = {0xBCDE0395, 0xE52F, 0x467C, {0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E}};
static const GUID LR_IID_IMMDeviceEnumerator = {0xA95664D2, 0x9614, 0x4F35, {0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6}};
static const GUID LR_IID_IAudioClient = {0x1CB9AD4C, 0xDBFA, 0x4C32, {0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2}};
static const GUID LR_IID_IAudioCaptureClient = {0xC8ADBD64, 0xE71E, 0x48A0, {0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17}};
static const GUID LR_IID_IAudioRenderClient = {0xF294ACFC, 0x3146, 0x4483, {0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2}};
static const GUID LR_IID_IAudioEndpointVolume = {0x5CDF2C82, 0x841E, 0x4546, {0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A}};
static const GUID LR_SUBTYPE_FLOAT = {0x00000003, 0x0000, 0x0010, {0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71}};

struct lr_cap {
	IMMDevice *dev;
	IAudioClient *ac;
	IAudioCaptureClient *cc;
	int bpf;
};

struct lr_ren {
	IMMDevice *dev;
	IAudioClient *ac;
	IAudioRenderClient *rc;
	UINT32 frames;
};

int lr_com_init(void) {
	return (int)CoInitializeEx(NULL, COINIT_MULTITHREADED);
}

static HRESULT get_default(IMMDevice **out) {
	IMMDeviceEnumerator *en = NULL;
	HRESULT hr = CoCreateInstance(&LR_CLSID_MMDeviceEnumerator, NULL, CLSCTX_ALL, &LR_IID_IMMDeviceEnumerator, (void **)&en);
	if (FAILED(hr))
		return hr;
	hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(en, eRender, eConsole, out);
	IMMDeviceEnumerator_Release(en);
	return hr;
}

static HRESULT copy_id(IMMDevice *dev, uint16_t *buf, int len) {
	LPWSTR id = NULL;
	HRESULT hr = IMMDevice_GetId(dev, &id);
	if (FAILED(hr))
		return hr;
	int n = (int)wcslen(id);
	if (n >= len)
		n = len - 1;
	memcpy(buf, id, n * 2);
	buf[n] = 0;
	CoTaskMemFree(id);
	return S_OK;
}

int lr_default_id(uint16_t *buf, int len) {
	IMMDevice *dev = NULL;
	HRESULT hr = get_default(&dev);
	if (FAILED(hr))
		return (int)hr;
	hr = copy_id(dev, buf, len);
	IMMDevice_Release(dev);
	return (int)hr;
}

// parse_fmt: kind 0 float32, 1 int16, 2 int24 packed, 3 int32; -1 unknown.
static int parse_fmt(const WAVEFORMATEX *wf, int *rate, int *ch, int *kind) {
	int isfloat = wf->wFormatTag == WAVE_FORMAT_IEEE_FLOAT;
	if (wf->wFormatTag == WAVE_FORMAT_EXTENSIBLE && wf->cbSize >= 22) {
		const WAVEFORMATEXTENSIBLE *x = (const WAVEFORMATEXTENSIBLE *)wf;
		isfloat = IsEqualGUID(&x->SubFormat, &LR_SUBTYPE_FLOAT);
	}
	*rate = (int)wf->nSamplesPerSec;
	*ch = (int)wf->nChannels;
	switch (wf->wBitsPerSample) {
	case 32: *kind = isfloat ? 0 : 3; break;
	case 16: *kind = isfloat ? -1 : 1; break;
	case 24: *kind = isfloat ? -1 : 2; break;
	default: *kind = -1;
	}
	return *kind >= 0;
}

void lr_cap_close(lr_cap *c) {
	if (!c)
		return;
	if (c->ac)
		IAudioClient_Stop(c->ac);
	if (c->cc)
		IAudioCaptureClient_Release(c->cc);
	if (c->ac)
		IAudioClient_Release(c->ac);
	if (c->dev)
		IMMDevice_Release(c->dev);
	free(c);
}

int lr_cap_open(lr_cap **out, int *rate, int *ch, int *kind, uint16_t *id, int idlen) {
	*out = NULL;
	lr_cap *c = (lr_cap *)calloc(1, sizeof(lr_cap));
	if (!c)
		return (int)E_OUTOFMEMORY;
	WAVEFORMATEX *wf = NULL;
	HRESULT hr = get_default(&c->dev);
	if (SUCCEEDED(hr))
		hr = copy_id(c->dev, id, idlen);
	if (SUCCEEDED(hr))
		hr = IMMDevice_Activate(c->dev, &LR_IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&c->ac);
	if (SUCCEEDED(hr))
		hr = IAudioClient_GetMixFormat(c->ac, &wf);
	if (SUCCEEDED(hr) && !parse_fmt(wf, rate, ch, kind))
		hr = AUDCLNT_E_UNSUPPORTED_FORMAT;
	if (SUCCEEDED(hr)) {
		c->bpf = wf->nBlockAlign;
		// Loopback has no event support before Windows 10: poll a 200 ms
		// buffer.
		hr = IAudioClient_Initialize(c->ac, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2000000, 0, wf, NULL);
	}
	if (wf)
		CoTaskMemFree(wf);
	if (SUCCEEDED(hr))
		hr = IAudioClient_GetService(c->ac, &LR_IID_IAudioCaptureClient, (void **)&c->cc);
	if (SUCCEEDED(hr))
		hr = IAudioClient_Start(c->ac);
	if (FAILED(hr)) {
		lr_cap_close(c);
		return (int)hr;
	}
	*out = c;
	return 0;
}

int lr_cap_read(lr_cap *c, uint8_t *buf, int cap_frames, int *frames) {
	*frames = 0;
	UINT32 next = 0;
	HRESULT hr = IAudioCaptureClient_GetNextPacketSize(c->cc, &next);
	while (SUCCEEDED(hr) && next > 0) {
		if (*frames + (int)next > cap_frames)
			break;
		BYTE *data = NULL;
		UINT32 n = 0;
		DWORD flags = 0;
		hr = IAudioCaptureClient_GetBuffer(c->cc, &data, &n, &flags, NULL, NULL);
		if (FAILED(hr))
			break;
		if (hr == AUDCLNT_S_BUFFER_EMPTY || n == 0) {
			hr = S_OK;
			break;
		}
		if ((flags & AUDCLNT_BUFFERFLAGS_SILENT) || !data)
			memset(buf + (size_t)(*frames) * c->bpf, 0, (size_t)n * c->bpf);
		else
			memcpy(buf + (size_t)(*frames) * c->bpf, data, (size_t)n * c->bpf);
		IAudioCaptureClient_ReleaseBuffer(c->cc, n);
		*frames += (int)n;
		hr = IAudioCaptureClient_GetNextPacketSize(c->cc, &next);
	}
	return FAILED(hr) ? (int)hr : 0;
}

void lr_ren_close(lr_ren *r) {
	if (!r)
		return;
	if (r->ac)
		IAudioClient_Stop(r->ac);
	if (r->rc)
		IAudioRenderClient_Release(r->rc);
	if (r->ac)
		IAudioClient_Release(r->ac);
	if (r->dev)
		IMMDevice_Release(r->dev);
	free(r);
}

int lr_ren_open(lr_ren **out, int *rate, int *ch, int *kind, int *buf_frames) {
	*out = NULL;
	lr_ren *r = (lr_ren *)calloc(1, sizeof(lr_ren));
	if (!r)
		return (int)E_OUTOFMEMORY;
	WAVEFORMATEX *wf = NULL;
	HRESULT hr = get_default(&r->dev);
	if (SUCCEEDED(hr))
		hr = IMMDevice_Activate(r->dev, &LR_IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&r->ac);
	if (SUCCEEDED(hr))
		hr = IAudioClient_GetMixFormat(r->ac, &wf);
	if (SUCCEEDED(hr) && !parse_fmt(wf, rate, ch, kind))
		hr = AUDCLNT_E_UNSUPPORTED_FORMAT;
	if (SUCCEEDED(hr))
		hr = IAudioClient_Initialize(r->ac, AUDCLNT_SHAREMODE_SHARED, 0, 1000000, 0, wf, NULL);
	if (wf)
		CoTaskMemFree(wf);
	if (SUCCEEDED(hr))
		hr = IAudioClient_GetBufferSize(r->ac, &r->frames);
	if (SUCCEEDED(hr))
		hr = IAudioClient_GetService(r->ac, &LR_IID_IAudioRenderClient, (void **)&r->rc);
	if (SUCCEEDED(hr))
		hr = IAudioClient_Start(r->ac);
	if (FAILED(hr)) {
		lr_ren_close(r);
		return (int)hr;
	}
	*buf_frames = (int)r->frames;
	*out = r;
	return 0;
}

int lr_ren_padding(lr_ren *r, int *pad) {
	UINT32 p = 0;
	HRESULT hr = IAudioClient_GetCurrentPadding(r->ac, &p);
	*pad = (int)p;
	return (int)hr;
}

int lr_ren_write(lr_ren *r, const uint8_t *data, int frames, int bpf) {
	BYTE *dst = NULL;
	HRESULT hr = IAudioRenderClient_GetBuffer(r->rc, (UINT32)frames, &dst);
	if (FAILED(hr))
		return (int)hr;
	memcpy(dst, data, (size_t)frames * bpf);
	return (int)IAudioRenderClient_ReleaseBuffer(r->rc, (UINT32)frames, 0);
}

int lr_set_mute(int on, int *prev) {
	IMMDevice *dev = NULL;
	IAudioEndpointVolume *vol = NULL;
	BOOL m = FALSE;
	HRESULT hr = get_default(&dev);
	if (SUCCEEDED(hr))
		hr = IMMDevice_Activate(dev, &LR_IID_IAudioEndpointVolume, CLSCTX_ALL, NULL, (void **)&vol);
	if (SUCCEEDED(hr))
		hr = IAudioEndpointVolume_GetMute(vol, &m);
	if (SUCCEEDED(hr))
		hr = IAudioEndpointVolume_SetMute(vol, on ? TRUE : FALSE, NULL);
	*prev = m ? 1 : 0;
	if (vol)
		IAudioEndpointVolume_Release(vol);
	if (dev)
		IMMDevice_Release(dev);
	return (int)hr;
}
