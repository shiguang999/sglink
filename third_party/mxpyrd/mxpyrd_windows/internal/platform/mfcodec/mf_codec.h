/*
 * Media Foundation H.264 / H.265 encoder and decoder shim for the LAN remote
 * assistance tool. See mf_codec.c.
 */
#ifndef MXPYRD_MF_CODEC_H
#define MXPYRD_MF_CODEC_H

#ifdef __cplusplus
extern "C" {
#endif

/* Codec ids, identical to the session package's wire values. */
#define MXPYRD_CODEC_H264 1
#define MXPYRD_CODEC_H265 2

typedef struct MxpyrdEnc MxpyrdEnc;
typedef struct MxpyrdDec MxpyrdDec;

/* COM for the calling thread (multithreaded apartment). */
int mxpyrd_mf_thread_init(void);
void mxpyrd_mf_thread_uninit(void);

/* Loads mfplat.dll and starts Media Foundation once per process. Returns 1
 * on success, 0 with a message in err when Media Foundation is missing
 * (Windows N editions, Server without Desktop Experience). */
int mxpyrd_mf_startup(char *err, int cap);

/* Enumerates codec MFTs. Writes one line per transform into buf:
 * "<enc|dec>\t<codec>\t<hw 0|1>\t<friendly name>\n". Returns the number
 * of lines. */
int mxpyrd_mf_list(char *buf, int cap);

/* Encoder. width/height must be even. allow_hw=0 restricts it to the
 * software Microsoft encoder (or another synchronous MFT). */
MxpyrdEnc *mxpyrd_enc_create(int codec, int width, int height, int fps, int kbps,
                           int allow_hw, char *err, int cap);
/* Name and hardware flag of the transform in use. */
void mxpyrd_enc_info(MxpyrdEnc *e, char *name, int cap, int *hw);
/* Encodes one BGRA picture of src_w x src_h (padded to the encoder size by
 * edge replication). bgra NULL re-encodes the previous picture. ts is the
 * presentation time in 100 ns units. Returns 1 with *out / *out_len set to
 * an Annex-B access unit owned by the encoder (valid until the next call),
 * 0 when the encoder buffered the input, -1 on error (message in err). */
int mxpyrd_enc_encode(MxpyrdEnc *e, const unsigned char *bgra, int stride,
                     int src_w, int src_h, int force_key, long long ts,
                     unsigned char **out, int *out_len, int *key,
                     char *err, int cap);
/* Changes the target bitrate. Returns 1 on success, 0 if unsupported. */
int mxpyrd_enc_set_bitrate(MxpyrdEnc *e, int kbps);
void mxpyrd_enc_destroy(MxpyrdEnc *e);

/* Decoder for width x height pictures (the size is only a hint). */
MxpyrdDec *mxpyrd_dec_create(int codec, int width, int height, char *err, int cap);
void mxpyrd_dec_info(MxpyrdDec *d, char *name, int cap, int *hw);
/* Feeds one access unit. When a picture comes out it is converted to BGRA
 * and written, cropped to dst_w x dst_h, into dst. Returns 1 with a
 * picture, 0 without, -1 on error. */
int mxpyrd_dec_decode(MxpyrdDec *d, const unsigned char *data, int len,
                     unsigned char *dst, int dst_stride, int dst_w, int dst_h,
                     char *err, int cap);
/* 1 once the decoder needed a drain after every frame to emit pictures. */
int mxpyrd_dec_drain_mode(MxpyrdDec *d);
void mxpyrd_dec_destroy(MxpyrdDec *d);

/* Human readable state for the self-test report. */
void mxpyrd_dec_describe(MxpyrdDec *d, char *buf, int cap);
void mxpyrd_enc_describe(MxpyrdEnc *e, char *buf, int cap);

/* Colour conversion helpers (BT.601 limited range), exported for tests. */
void mxpyrd_bgra_to_nv12(const unsigned char *src, int stride, int sw, int sh,
                        unsigned char *dst, int dw, int dh);
void mxpyrd_nv12_to_bgra(const unsigned char *y, const unsigned char *uv,
                        int pitch, unsigned char *dst, int dst_stride,
                        int w, int h);

#ifdef __cplusplus
}
#endif

#endif
