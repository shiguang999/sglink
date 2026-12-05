#ifndef MXPYRD_FF_CODEC_H
#define MXPYRD_FF_CODEC_H

typedef struct FFEnc FFEnc;
typedef struct FFDec FFDec;
typedef struct FFRender FFRender;
struct AVFrame;
struct AVBufferRef;

/* v1.28 graphics-card drawing (ff_render.c): a D3D11 device and a swap chain
 * on hwnd (a child window over the picture). Decoders opened on it present
 * their pictures straight to the window. Reference counted: the decoder
 * holds one; ff_render_close drops one. */
FFRender *ff_render_open(void *hwnd, int w, int h, char *err, int err_cap);
void ff_render_ref(FFRender *r);
void ff_render_close(FFRender *r);
void ff_render_resize(FFRender *r, int w, int h);
void ff_render_redraw(FFRender *r);
/* 1 once drawing failed (why says how); the decoder then copies back. */
int ff_render_failed(FFRender *r, char *why, int cap);
struct AVBufferRef *ff_render_device(FFRender *r);
int ff_render_frame(FFRender *r, struct AVFrame *f);

/* full_chroma asks for 4:4:4 (v1.25 "true colour": NVENC from BGRA, libx264
 * from YUV444P); *is444 says whether the encoder runs that way.
 * codec: 1 = H.264, 2 = H.265, 3 = AV1 (hardware only). allow_hw: 0 libx264 only, 1 hardware then
 * libx264, 2 hardware only.
 * name receives the encoder name, hw whether it is a hardware encoder. */
FFEnc *ff_enc_open(int codec, int width, int height, int fps, int kbps, int allow_hw,
                   int full_chroma, char *name, int name_cap, int *hw, int *is444, char *err, int err_cap);
/* bgra NULL re-encodes the previous picture. Returns 1 with output, 0 when
 * the encoder buffered the frame, -1 on error. *out stays valid until the
 * next call. */
int ff_enc_encode(FFEnc *e, const unsigned char *bgra, int stride, int src_w, int src_h,
                  int force_key, unsigned char **out, int *out_len, int *key, char *err, int err_cap);
/* Stripe-parallel input: ff_enc_begin prepares the picture for a w x h
 * BGRA source and returns the number of stripes n (at most want, -1 on
 * error); ff_enc_stripe(e, i, ...) for every i in [0, n) may then run on
 * different threads at once; finally ff_enc_encode with bgra NULL encodes
 * the prepared picture. */
int ff_enc_begin(FFEnc *e, int w, int h, int want);
int ff_enc_stripe(FFEnc *e, int i, const unsigned char *bgra, int stride);
/* 1 when the encoder takes the new bitrate at runtime, 0 otherwise. */
int ff_enc_set_bitrate(FFEnc *e, int kbps);
/* Reference frame invalidation (libx264 only): ff_enc_can_invalidate says
 * whether it works, ff_enc_last_pts gives the pts of the newest output
 * frame (-1 before the first), ff_enc_invalidate makes the encoder stop
 * referencing every frame with pts >= pts; the next frame then references
 * only older ones (an IDR when none is left). 0 on success, -1 otherwise.
 * Call between ff_enc_encode calls only. */
int ff_enc_can_invalidate(FFEnc *e);
long long ff_enc_last_pts(FFEnc *e);
int ff_enc_invalidate(FFEnc *e, long long pts);
void ff_enc_close(FFEnc *e);

/* v1.28: an encoder fed from a BGRA D3D11 texture on device (the DXGI
 * duplicator's): colour conversion and encoding stay on the card. Hardware
 * encoders only; fails on odd sizes or devices without a video processor. */
FFEnc *ff_enc_open_gpu(int codec, int width, int height, int fps, int kbps, void *device,
                       char *name, int name_cap, char *err, int err_cap);
/* src NULL re-encodes the previous texture. Same results as ff_enc_encode. */
int ff_enc_encode_gpu(FFEnc *e, void *src, int force_key, unsigned char **out, int *out_len, int *key,
                      char *err, int err_cap);
int ff_enc_is_gpu(FFEnc *e);

/* codec 3 (AV1) decodes with dav1d. hw = 1 (v1.27) decodes on the graphics
 * card through D3D11VA (H.264 / H.265 / AV1) and copies each picture back
 * to memory; it fails to open when no D3D11 video device is available, and
 * a stream the card cannot decode (H.265 4:4:4 on most cards) silently
 * falls back to FFmpeg's software path, except AV1, which then errors. */
FFDec *ff_dec_open(int codec, int hw, FFRender *r, char *name, int name_cap, char *err, int err_cap);
/* 1 when the newest picture was drawn on the window by the renderer (no
 * picture to convert: skip ff_dec_begin). */
int ff_dec_presented(FFDec *d);
/* 1 while the newest picture came out of the graphics card. */
int ff_dec_is_hw(FFDec *d);
/* FFmpeg's recent warnings and errors (collected once a hardware decoder
 * has been opened), oldest first, one per line; clears them. */
int ff_take_log(char *buf, int cap);
/* Decodes one Annex-B access unit into dst (BGRA, dst_w x dst_h, cropped).
 * Returns 1 when a picture was written, 0 when none came out, -1 on error. */
int ff_dec_decode(FFDec *d, const unsigned char *data, int len, unsigned char *dst, int dst_stride,
                  int dst_w, int dst_h, char *err, int err_cap);
/* Stripe-parallel decode: ff_dec_send returns 1 when a picture came out;
 * ff_dec_begin returns the stripe count for converting it into a
 * dst_w x dst_h BGRA buffer; ff_dec_stripe may run concurrently;
 * ff_dec_end releases the picture. */
int ff_dec_send(FFDec *d, const unsigned char *data, int len, char *err, int err_cap);
int ff_dec_begin(FFDec *d, int dst_w, int dst_h, int want);
int ff_dec_stripe(FFDec *d, int i, unsigned char *dst, int dst_stride);
void ff_dec_end(FFDec *d);
void ff_dec_close(FFDec *d);

/* Hardware encoders that opened in a probe, as a bit mask per codec:
 * bit 0 nvenc, bit 1 amf, bit 2 qsv. */
int ff_probe_hw(int codec);
int ff_has_dav1d(void);
const char *ff_version(void);
/* FFmpeg log level (AV_LOG_*), for tests; quiet by default. */
void ff_log_level(int level);

#endif
