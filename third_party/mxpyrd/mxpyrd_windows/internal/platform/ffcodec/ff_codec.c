//go:build windows && cgo && ffmpeg

/* FFmpeg-based H.264 / H.265 encoding and decoding for mxpyrd: hardware
 * encoders (NVENC, AMF, Quick Sync) first, libx264 as the software
 * encoder, FFmpeg's native decoders. Built only with the "ffmpeg" tag. */
#define COBJMACROS
#include "ff_codec.h"

#include <stdio.h>
#include <string.h>
#include <libavcodec/avcodec.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libavutil/log.h>
#include <libavutil/pixdesc.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <d3d11.h>
#include <windows.h>
#include <libswscale/swscale.h>
#include <stdint.h>
#include <x264.h>

/* The first fields of FFmpeg's private libx264 context (libavcodec/libx264.c,
 * FFmpeg 7.1 built against the same x264.h). Only read for "libx264" to reach
 * the x264 handle for x264_encoder_invalidate_reference, which FFmpeg does
 * not expose. */
static int ff_log_wanted = AV_LOG_QUIET;
static int ff_log_hooked;
/* Keeps FFmpeg at warning level once the log capture is on (v1.27). */
static void ff_apply_level(void) {
    av_log_set_level(ff_log_hooked && ff_log_wanted < AV_LOG_WARNING ? AV_LOG_WARNING : ff_log_wanted);
}

/* Tests turn FFmpeg's own log on (to stderr). */
void ff_log_level(int level) {
    ff_log_wanted = level;
    ff_apply_level();
}

typedef struct X264Head {
    const void *av_class;
    x264_param_t params;
    x264_t *enc;
} X264Head;

static void set_err(char *err, int cap, const char *fmt, int code, const char *what) {
    char buf[128] = {0};
    if (code != 0) {
        av_strerror(code, buf, sizeof(buf));
    }
    if (err && cap > 0) {
        snprintf(err, cap, fmt, what ? what : "", buf);
    }
}

/* Colour conversion runs in horizontal stripes so the caller can spread it
 * over several cores (see ff_enc_begin / ff_dec_begin). */
#define FF_MAX_STRIPES 16

typedef struct Stripes {
    struct SwsContext *sws[FF_MAX_STRIPES];
    int y[FF_MAX_STRIPES + 1];
    int n, w, h, fmt;
} Stripes;

static void stripes_free(Stripes *s) {
    for (int i = 0; i < FF_MAX_STRIPES; i++) {
        sws_freeContext(s->sws[i]);
        s->sws[i] = NULL;
    }
    s->n = 0;
}

/* stripes_plan splits h rows into at most want stripes of even height
 * (at least 64 rows each). Contexts are rebuilt only when needed;
 * need_sws 0 plans rows without converters (straight copies). */
static int stripes_plan(Stripes *s, int w, int h, int want, int src_fmt, int dst_fmt, int need_sws) {
    int n = want < 1 ? 1 : want;
    if (n > FF_MAX_STRIPES) n = FF_MAX_STRIPES;
    while (n > 1 && h / n < 64) n--;
    int rows = ((h + n - 1) / n + 1) & ~1;
    if (s->n == n && s->w == w && s->h == h && s->fmt == src_fmt && (!need_sws || s->sws[0])) {
        return n;
    }
    stripes_free(s);
    for (int i = 0; i <= n; i++) {
        int y = i * rows;
        s->y[i] = y > h ? h : y;
    }
    s->y[n] = h;
    if (need_sws) {
        for (int i = 0; i < n; i++) {
            int sh = s->y[i + 1] - s->y[i];
            if (sh <= 0) continue;
            s->sws[i] = sws_getContext(w, sh, src_fmt, w, sh, dst_fmt, SWS_POINT, NULL, NULL, NULL);
            if (!s->sws[i]) {
                stripes_free(s);
                return -1;
            }
        }
    }
    s->n = n;
    s->w = w;
    s->h = h;
    s->fmt = src_fmt;
    return n;
}

typedef struct FFEncGPU FFEncGPU;
static void gpu_free(FFEncGPU *g);

struct FFEnc {
    FFEncGPU *gpu;    /* v1.28: encodes the captured texture on the card */
    Stripes st;
    int in_fmt; /* AV_PIX_FMT_BGRA when the encoder converts on the GPU */
    AVCodecContext *ctx;
    AVFrame *frame;
    AVPacket *pkt;
    struct SwsContext *sws;
    int sws_w, sws_h;
    int width, height, fps;
    int have_picture;
    int64_t pts;
    int dyn_bitrate;
    int can_rfi;      /* libx264: reference frame invalidation works */
    int64_t last_pts; /* pts of the newest output packet */
    unsigned char *out;
    int out_cap;
};

struct FFDec {
    Stripes st;
    AVFrame *out;
    AVCodecContext *ctx;
    AVFrame *frame;
    AVFrame *sw;       /* hw: the picture copied back from the card */
    AVBufferRef *hwdev; /* hw: D3D11VA device */
    int hw_last;       /* the newest picture was decoded on the card */
    FFRender *r;       /* v1.28: draws D3D11 pictures on the window */
    int presented;     /* the newest picture went to r */
    AVPacket *pkt;
    struct SwsContext *sws;
    int sws_fmt, sws_sw, sws_sh, sws_dw, sws_dh;
};

static const char *hw_names_h264[] = {"h264_nvenc", "h264_amf", "h264_qsv"};
static const char *hw_names_hevc[] = {"hevc_nvenc", "hevc_amf", "hevc_qsv"};
static const char *hw_names_av1[] = {"av1_nvenc", "av1_amf", "av1_qsv"};

static const char **hw_names(int codec) {
    return codec == 3 ? hw_names_av1 : codec == 2 ? hw_names_hevc : hw_names_h264;
}

static void enc_tune(AVCodecContext *c, const char *name, int full) {
    if (strstr(name, "nvenc")) {
        if (full) {
            av_opt_set(c->priv_data, "rgb_mode", "yuv444", 0);
        }
        av_opt_set(c->priv_data, "preset", "p1", 0);
        av_opt_set(c->priv_data, "tune", "ull", 0);
        av_opt_set(c->priv_data, "rc", "cbr", 0);
        av_opt_set_int(c->priv_data, "zerolatency", 1, 0);
        av_opt_set_int(c->priv_data, "delay", 0, 0);
        av_opt_set_int(c->priv_data, "forced-idr", 1, 0);
    } else if (strstr(name, "amf")) {
        av_opt_set(c->priv_data, "usage", "ultralowlatency", 0);
        av_opt_set(c->priv_data, "quality", "speed", 0);
        av_opt_set(c->priv_data, "rc", "cbr", 0);
        av_opt_set_int(c->priv_data, "forced_idr", 1, 0);
        /* AV1: the sequence header with every keyframe, so a viewer can
         * start (or restart) on any of them. */
        av_opt_set(c->priv_data, "header_insertion_mode", "frame", 0);
    } else if (strstr(name, "qsv")) {
        av_opt_set(c->priv_data, "preset", "veryfast", 0);
        av_opt_set_int(c->priv_data, "async_depth", 1, 0);
        av_opt_set_int(c->priv_data, "forced_idr", 1, 0);
        av_opt_set_int(c->priv_data, "low_delay_brc", 1, 0);
    } else if (strstr(name, "libx264")) {
        av_opt_set(c->priv_data, "preset", "superfast", 0);
        av_opt_set(c->priv_data, "tune", "zerolatency", 0);
        av_opt_set_int(c->priv_data, "forced-idr", 1, 0);
        /* VBV keeps each frame near the target so a full-screen change
         * does not stall the link. */
        /* dpb-size keeps extra older frames in the decoded picture buffer
         * on both sides without searching them (motion estimation still
         * uses one reference, so no speed cost): after a loss on the UDP
         * channel the encoder can then reference a frame the viewer did
         * receive instead of sending a keyframe (see ff_enc_invalidate).
         * Capped so the stream stays within level 5.1's DPB limit. */
        int mbs = ((c->width + 15) / 16) * ((c->height + 15) / 16);
        int dpb = mbs > 0 ? 184320 / mbs : 1;
        if (dpb > 8) dpb = 8;
        if (dpb < 1) dpb = 1;
        char params[96];
        snprintf(params, sizeof(params), "repeat-headers=1:annexb=1:dpb-size=%d", dpb);
        av_opt_set(c->priv_data, "x264-params", params, 0);
    }
}

static AVCodecContext *enc_try(const char *name, int width, int height, int fps, int kbps, int pix_fmt, int full, int *code) {
    const AVCodec *codec = avcodec_find_encoder_by_name(name);
    *code = AVERROR_ENCODER_NOT_FOUND;
    if (!codec) {
        return NULL;
    }
    AVCodecContext *c = avcodec_alloc_context3(codec);
    if (!c) {
        *code = AVERROR(ENOMEM);
        return NULL;
    }
    c->width = width;
    c->height = height;
    c->time_base = (AVRational){1, fps > 0 ? fps : 30};
    c->framerate = (AVRational){fps > 0 ? fps : 30, 1};
    c->pix_fmt = pix_fmt;
    c->bit_rate = (int64_t)kbps * 1000;
    c->rc_max_rate = c->bit_rate;
    /* About a third of a second of buffer: low delay without starving
     * the rate control on a full-screen change. */
    c->rc_buffer_size = (int)(c->bit_rate / 3);
    c->gop_size = 600;
    c->max_b_frames = 0;
    c->thread_count = 0;
    c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    enc_tune(c, name, full);
    *code = avcodec_open2(c, codec, NULL);
    if (*code < 0) {
        avcodec_free_context(&c);
        return NULL;
    }
    return c;
}

FFEnc *ff_enc_open(int codec, int width, int height, int fps, int kbps, int allow_hw,
                   int full_chroma, char *name, int name_cap, int *hw, int *is444, char *err, int err_cap) {
    ff_apply_level();
    const char **names = hw_names(codec);
    AVCodecContext *c = NULL;
    const char *used = NULL;
    int code = 0;
    int in_fmt = AV_PIX_FMT_NV12;
    char tried[256] = {0};
    *hw = 0;
    *is444 = 0;
    if (allow_hw) {
        for (int i = 0; i < 3 && !c; i++) {
            /* NVENC and Quick Sync H.265 take BGRA and convert on the GPU,
             * which saves the CPU colour conversion entirely. */
            if (full_chroma && strstr(names[i], "nvenc")) {
                /* 4:4:4 straight from BGRA; cards without it fail to open. */
                c = enc_try(names[i], width, height, fps, kbps, AV_PIX_FMT_BGRA, 1, &code);
                if (c) {
                    in_fmt = AV_PIX_FMT_BGRA;
                    *is444 = 1;
                }
            }
            /* v1.27: Quick Sync H.265 fed BGRA encodes 4:4:4 (RExt profile),
             * so it is only used that way for true colour; before v1.27 it
             * sent 4:4:4 with true colour off, which costs bitrate and
             * cannot be decoded on the graphics card through D3D11VA. */
            if (!c && full_chroma && strcmp(names[i], "hevc_qsv") == 0) {
                c = enc_try(names[i], width, height, fps, kbps, AV_PIX_FMT_BGRA, 0, &code);
                if (c) {
                    in_fmt = AV_PIX_FMT_BGRA;
                    *is444 = 1;
                }
            }
            if (!c && strstr(names[i], "nvenc")) {
                c = enc_try(names[i], width, height, fps, kbps, AV_PIX_FMT_BGRA, 0, &code);
                if (c) in_fmt = AV_PIX_FMT_BGRA;
            }
            if (!c) {
                c = enc_try(names[i], width, height, fps, kbps, AV_PIX_FMT_NV12, 0, &code);
            }
            if (c) {
                used = names[i];
                *hw = 1;
            } else {
                char e[96] = {0};
                av_strerror(code, e, sizeof(e));
                size_t n = strlen(tried);
                snprintf(tried + n, sizeof(tried) - n, "%s%s: %s", n ? "；" : "", names[i], e);
            }
        }
    }
    if (!c && codec == 1 && allow_hw != 2) {
        if (full_chroma) {
            c = enc_try("libx264", width, height, fps, kbps, AV_PIX_FMT_YUV444P, 0, &code);
            if (c) {
                in_fmt = AV_PIX_FMT_YUV444P;
                *is444 = 1;
            }
        }
        if (!c) {
            c = enc_try("libx264", width, height, fps, kbps, AV_PIX_FMT_NV12, 0, &code);
        }
        used = "libx264";
    }
    if (!c) {
        if (err && err_cap > 0) {
            snprintf(err, err_cap, "FFmpeg 没有可用的编码器（%s）", tried[0] ? tried : "未编译");
        }
        return NULL;
    }
    FFEnc *e = calloc(1, sizeof(FFEnc));
    e->ctx = c;
    e->width = width;
    e->height = height;
    e->fps = fps > 0 ? fps : 30;
    e->frame = av_frame_alloc();
    e->pkt = av_packet_alloc();
    e->in_fmt = in_fmt;
    e->frame->format = in_fmt;
    e->frame->width = width;
    e->frame->height = height;
    if (av_frame_get_buffer(e->frame, 32) < 0) {
        ff_enc_close(e);
        set_err(err, err_cap, "无法分配帧%s%s", 0, "");
        return NULL;
    }
    e->dyn_bitrate = strstr(used, "nvenc") != NULL || strstr(used, "libx264") != NULL;
    e->can_rfi = strcmp(used, "libx264") == 0 && c->codec && strcmp(c->codec->name, "libx264") == 0 &&
                 c->priv_data && ((X264Head *)c->priv_data)->enc != NULL;
    e->last_pts = -1;
    snprintf(name, name_cap, "FFmpeg %s", used);
    return e;
}

int ff_enc_begin(FFEnc *e, int w, int h, int want) {
    if (w <= 0 || h <= 0 || w > e->width || h > e->height) {
        return -1;
    }
    if (av_frame_make_writable(e->frame) < 0) {
        return -1;
    }
    if (w < e->width || h < e->height) {
        /* Odd source sizes are padded: clear the frame first. */
        if (e->in_fmt == AV_PIX_FMT_BGRA) {
            memset(e->frame->data[0], 0, (size_t)e->frame->linesize[0] * e->height);
        } else if (e->in_fmt == AV_PIX_FMT_YUV444P) {
            memset(e->frame->data[0], 16, (size_t)e->frame->linesize[0] * e->height);
            memset(e->frame->data[1], 128, (size_t)e->frame->linesize[1] * e->height);
            memset(e->frame->data[2], 128, (size_t)e->frame->linesize[2] * e->height);
        } else {
            memset(e->frame->data[0], 16, (size_t)e->frame->linesize[0] * e->height);
            memset(e->frame->data[1], 128, (size_t)e->frame->linesize[1] * (e->height / 2));
        }
    }
    int n = stripes_plan(&e->st, w, h, want, AV_PIX_FMT_BGRA,
                         e->in_fmt == AV_PIX_FMT_YUV444P ? AV_PIX_FMT_YUV444P : AV_PIX_FMT_NV12,
                         e->in_fmt != AV_PIX_FMT_BGRA);
    if (n > 0) {
        e->have_picture = 1;
    }
    return n;
}

int ff_enc_stripe(FFEnc *e, int i, const unsigned char *bgra, int stride) {
    Stripes *s = &e->st;
    if (i < 0 || i >= s->n) return -1;
    int y0 = s->y[i], y1 = s->y[i + 1];
    if (y1 <= y0) return 0;
    if (e->in_fmt == AV_PIX_FMT_BGRA) {
        for (int y = y0; y < y1; y++) {
            memcpy(e->frame->data[0] + (size_t)y * e->frame->linesize[0], bgra + (size_t)y * stride, (size_t)s->w * 4);
        }
        return 0;
    }
    const uint8_t *src[1] = {bgra + (size_t)y0 * stride};
    int src_stride[1] = {stride};
    if (e->in_fmt == AV_PIX_FMT_YUV444P) {
        uint8_t *d3[3];
        int s3[3];
        for (int p = 0; p < 3; p++) {
            d3[p] = e->frame->data[p] + (size_t)y0 * e->frame->linesize[p];
            s3[p] = e->frame->linesize[p];
        }
        sws_scale(s->sws[i], src, src_stride, 0, y1 - y0, d3, s3);
        return 0;
    }
    uint8_t *dst[2] = {e->frame->data[0] + (size_t)y0 * e->frame->linesize[0],
                       e->frame->data[1] + (size_t)(y0 / 2) * e->frame->linesize[1]};
    int dst_stride[2] = {e->frame->linesize[0], e->frame->linesize[1]};
    sws_scale(s->sws[i], src, src_stride, 0, y1 - y0, dst, dst_stride);
    return 0;
}

static int enc_convert(FFEnc *e, const unsigned char *bgra, int stride, int w, int h) {
    int n = ff_enc_begin(e, w, h, 1);
    if (n < 1) return -1;
    for (int i = 0; i < n; i++) {
        if (ff_enc_stripe(e, i, bgra, stride) < 0) return -1;
    }
    return 0;
}

int ff_enc_encode(FFEnc *e, const unsigned char *bgra, int stride, int src_w, int src_h,
                  int force_key, unsigned char **out, int *out_len, int *key, char *err, int err_cap) {
    *out = NULL;
    *out_len = 0;
    *key = 0;
    if (bgra) {
        if (src_w <= 0 || src_h <= 0 || src_w > e->width || src_h > e->height) {
            if (err) snprintf(err, err_cap, "输入尺寸 %dx%d 与编码器 %dx%d 不符", src_w, src_h, e->width, e->height);
            return -1;
        }
        if (enc_convert(e, bgra, stride, src_w, src_h) < 0) {
            if (err) snprintf(err, err_cap, "颜色转换失败");
            return -1;
        }
        e->have_picture = 1;
    } else if (!e->have_picture) {
        return 0;
    }
    e->frame->pts = e->pts++;
    e->frame->pict_type = force_key ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    if (force_key) {
        e->frame->flags |= AV_FRAME_FLAG_KEY;
    } else {
        e->frame->flags &= ~AV_FRAME_FLAG_KEY;
    }
    int r = avcodec_send_frame(e->ctx, e->frame);
    if (r < 0 && r != AVERROR(EAGAIN)) {
        set_err(err, err_cap, "编码失败%s：%s", r, "");
        return -1;
    }
    int total = 0;
    for (;;) {
        r = avcodec_receive_packet(e->ctx, e->pkt);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) {
            break;
        }
        if (r < 0) {
            set_err(err, err_cap, "读取编码输出失败%s：%s", r, "");
            return -1;
        }
        if (total + e->pkt->size > e->out_cap) {
            int cap = (total + e->pkt->size) * 2;
            unsigned char *n = realloc(e->out, cap);
            if (!n) {
                av_packet_unref(e->pkt);
                return -1;
            }
            e->out = n;
            e->out_cap = cap;
        }
        memcpy(e->out + total, e->pkt->data, e->pkt->size);
        total += e->pkt->size;
        if (e->pkt->flags & AV_PKT_FLAG_KEY) {
            *key = 1;
        }
        if (e->pkt->pts != AV_NOPTS_VALUE) {
            e->last_pts = e->pkt->pts;
        }
        av_packet_unref(e->pkt);
    }
    if (total == 0) {
        return 0;
    }
    *out = e->out;
    *out_len = total;
    return 1;
}

int ff_enc_set_bitrate(FFEnc *e, int kbps) {
    if (!e->dyn_bitrate || kbps <= 0) {
        return 0;
    }
    e->ctx->bit_rate = (int64_t)kbps * 1000;
    e->ctx->rc_max_rate = e->ctx->bit_rate;
    e->ctx->rc_buffer_size = (int)(e->ctx->bit_rate / 3);
    return 1;
}

int ff_enc_can_invalidate(FFEnc *e) {
    return e && e->can_rfi;
}

long long ff_enc_last_pts(FFEnc *e) {
    return e ? (long long)e->last_pts : -1;
}

int ff_enc_invalidate(FFEnc *e, long long pts) {
    if (!e || !e->can_rfi || pts < 0 || pts > e->last_pts) {
        return -1;
    }
    X264Head *x = (X264Head *)e->ctx->priv_data;
    if (!x || !x->enc) {
        return -1;
    }
    return x264_encoder_invalidate_reference(x->enc, (int64_t)pts) == 0 ? 0 : -1;
}

void ff_enc_close(FFEnc *e) {
    if (!e) return;
    avcodec_free_context(&e->ctx);
    gpu_free(e->gpu);
    av_frame_free(&e->frame);
    av_packet_free(&e->pkt);
    sws_freeContext(e->sws);
    stripes_free(&e->st);
    free(e->out);
    free(e);
}

/* FFmpeg log capture (v1.27): the reason a hardware decoder falls back to
 * software only shows up in FFmpeg's log, so warnings and errors are kept
 * in a small ring for mxpyrd's own log. */
#define FF_LOG_LINES 8
static char ff_log_ring[FF_LOG_LINES][160];
static int ff_log_head, ff_log_count;
static CRITICAL_SECTION ff_log_cs;

static void ff_log_cb(void *avcl, int level, const char *fmt, va_list vl) {
    if (ff_log_wanted >= level) {
        va_list v2;
        va_copy(v2, vl);
        av_log_default_callback(avcl, level, fmt, v2);
        va_end(v2);
    }
    if (level > AV_LOG_WARNING) return;
    char line[160];
    int pp = 1;
    av_log_format_line(avcl, level, fmt, vl, line, sizeof(line), &pp);
    size_t n = strlen(line);
    while (n > 0 && (line[n - 1] == '\n' || line[n - 1] == '\r')) line[--n] = 0;
    if (n == 0) return;
    EnterCriticalSection(&ff_log_cs);
    int i = (ff_log_head + ff_log_count) % FF_LOG_LINES;
    if (ff_log_count == FF_LOG_LINES) ff_log_head = (ff_log_head + 1) % FF_LOG_LINES;
    else ff_log_count++;
    snprintf(ff_log_ring[i], sizeof(ff_log_ring[i]), "%s", line);
    LeaveCriticalSection(&ff_log_cs);
}

static void ff_log_hook(void) {
    if (!ff_log_hooked) {
        InitializeCriticalSection(&ff_log_cs);
        ff_log_hooked = 1;
        av_log_set_callback(ff_log_cb);
    }
    av_log_set_level(ff_log_wanted > AV_LOG_WARNING ? ff_log_wanted : AV_LOG_WARNING);
}

int ff_take_log(char *buf, int cap) {
    if (!ff_log_hooked || cap <= 0) return 0;
    int len = 0;
    buf[0] = 0;
    EnterCriticalSection(&ff_log_cs);
    for (int k = 0; k < ff_log_count; k++) {
        int w = snprintf(buf + len, cap - len, "%s%s", len ? "\n" : "", ff_log_ring[(ff_log_head + k) % FF_LOG_LINES]);
        if (w < 0 || w >= cap - len) break;
        len += w;
    }
    ff_log_head = ff_log_count = 0;
    LeaveCriticalSection(&ff_log_cs);
    return len;
}

/* hw decoding: take the D3D11 surface format when the hwaccel offers it,
 * otherwise the first software format (FFmpeg then decodes in software). */
static enum AVPixelFormat ff_dec_get_format(AVCodecContext *c, const enum AVPixelFormat *fmts) {
    char list[120] = {0};
    int len = 0;
    for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE && len < (int)sizeof(list) - 20; p++) {
        const char *nm = av_get_pix_fmt_name(*p);
        len += snprintf(list + len, sizeof(list) - len, "%s%s", len ? "," : "", nm ? nm : "?");
    }
    av_log(c, AV_LOG_WARNING, "get_format %dx%d profile %d: %s\n", c->coded_width, c->coded_height, c->profile, list);
    for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE; p++) {
        if (*p == AV_PIX_FMT_D3D11) return *p;
    }
    for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE; p++) {
        const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(*p);
        if (d && !(d->flags & AV_PIX_FMT_FLAG_HWACCEL)) return *p;
    }
    return AV_PIX_FMT_NONE;
}

FFDec *ff_dec_open(int codec, int hw, FFRender *rend, char *name, int name_cap, char *err, int err_cap) {
    ff_apply_level();
    AVBufferRef *hwdev = NULL;
    if (hw && rend && ff_render_device(rend)) {
        ff_log_hook();
        hwdev = av_buffer_ref(ff_render_device(rend));
    } else if (hw) {
        rend = NULL;
        ff_log_hook();
        int hr = av_hwdevice_ctx_create(&hwdev, AV_HWDEVICE_TYPE_D3D11VA, NULL, NULL, 0);
        if (hr < 0) {
            set_err(err, err_cap, "显卡解码不可用（D3D11VA）%s：%s", hr, "");
            return NULL;
        }
    }
    /* AV1 on the card needs FFmpeg's native "av1" decoder (the hwaccel
     * host); avcodec_find_decoder(AV1) returns libdav1d, registered first. */
    const AVCodec *dc = codec == 3 ? avcodec_find_decoder_by_name(hw ? "av1" : "libdav1d")
                      : avcodec_find_decoder(codec == 2 ? AV_CODEC_ID_HEVC : AV_CODEC_ID_H264);
    if (!dc) {
        av_buffer_unref(&hwdev);
        if (err) snprintf(err, err_cap, "FFmpeg 没有 %s 解码器", codec == 3 ? "AV1" : codec == 2 ? "H.265" : "H.264");
        return NULL;
    }
    AVCodecContext *c = avcodec_alloc_context3(dc);
    c->thread_count = 0;
    c->thread_type = FF_THREAD_SLICE; /* frame threads add a frame of delay each */
    c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    c->flags2 |= AV_CODEC_FLAG2_FAST;
    if (ff_log_wanted >= AV_LOG_DEBUG) {
        c->debug |= FF_DEBUG_PICT_INFO;
    }
    if (hw) {
        c->hw_device_ctx = av_buffer_ref(hwdev);
        c->get_format = ff_dec_get_format;
        c->thread_count = 1; /* the card does the work; threads only add delay */
        c->thread_type = 0;
        if (rend) c->extra_hw_frames = 2; /* the renderer keeps the newest one */
    } else if (codec == 3) {
        /* dav1d: no frame delay (output each picture as soon as it is
         * decoded), its own tile and frame threads. */
        av_opt_set_int(c->priv_data, "max_frame_delay", 1, 0);
        c->thread_type = 0;
    }
    int r = avcodec_open2(c, dc, NULL);
    if (r < 0) {
        av_buffer_unref(&hwdev);
        avcodec_free_context(&c);
        set_err(err, err_cap, "打开解码器失败%s：%s", r, "");
        return NULL;
    }
    FFDec *d = calloc(1, sizeof(FFDec));
    d->ctx = c;
    d->frame = av_frame_alloc();
    d->pkt = av_packet_alloc();
    d->sws_fmt = -1;
    d->out = av_frame_alloc();
    d->st.fmt = -1;
    d->hwdev = hwdev;
    if (hw) d->sw = av_frame_alloc();
    if (hw && rend) {
        d->r = rend;
        ff_render_ref(rend);
    }
    snprintf(name, name_cap, hw ? "FFmpeg %s（D3D11VA 显卡）" : "FFmpeg %s", dc->name);
    return d;
}

int ff_dec_send(FFDec *d, const unsigned char *data, int len, char *err, int err_cap) {
    d->pkt->data = (uint8_t *)data;
    d->pkt->size = len;
    int r = avcodec_send_packet(d->ctx, d->pkt);
    if (r < 0 && r != AVERROR(EAGAIN)) {
        set_err(err, err_cap, "解码失败%s：%s", r, "");
        return -1;
    }
    int got = 0;
    for (;;) {
        r = avcodec_receive_frame(d->ctx, d->frame);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) {
            break;
        }
        if (r < 0) {
            set_err(err, err_cap, "解码失败%s：%s", r, "");
            return -1;
        }
        av_frame_unref(d->out);
        d->presented = 0;
        if (d->frame->format == AV_PIX_FMT_D3D11 && d->r && ff_render_frame(d->r, d->frame) == 0) {
            /* Drawn on the window straight from the card. */
            av_frame_unref(d->frame);
            d->hw_last = 1;
            d->presented = 1;
        } else if (d->frame->format == AV_PIX_FMT_D3D11) {
            /* Copy the picture back from the card (NV12 / P010); the
             * colour conversion below then runs as for software frames. */
            av_frame_unref(d->sw);
            r = av_hwframe_transfer_data(d->sw, d->frame, 0);
            if (r < 0) {
                av_frame_unref(d->frame);
                set_err(err, err_cap, "从显卡取回画面失败%s：%s", r, "");
                return -1;
            }
            av_frame_copy_props(d->sw, d->frame);
            av_frame_unref(d->frame);
            av_frame_move_ref(d->out, d->sw);
            d->hw_last = 1;
        } else {
            av_frame_move_ref(d->out, d->frame);
            d->hw_last = 0;
        }
        got = 1;
    }
    return got;
}

int ff_dec_begin(FFDec *d, int dst_w, int dst_h, int want) {
    if (!d->out->data[0]) return -1;
    int w = d->out->width < dst_w ? d->out->width : dst_w;
    int h = d->out->height < dst_h ? d->out->height : dst_h;
    if (w <= 0 || h <= 0) return -1;
    return stripes_plan(&d->st, w, h, want, d->out->format, AV_PIX_FMT_BGRA, 1);
}

int ff_dec_stripe(FFDec *d, int i, unsigned char *dst, int dst_stride) {
    Stripes *s = &d->st;
    if (i < 0 || i >= s->n) return -1;
    int y0 = s->y[i], y1 = s->y[i + 1];
    if (y1 <= y0) return 0;
    const AVPixFmtDescriptor *desc = av_pix_fmt_desc_get(d->out->format);
    int ch = desc ? desc->log2_chroma_h : 1;
    const uint8_t *src[4] = {0};
    int ss[4] = {0};
    for (int p = 0; p < 4 && d->out->data[p]; p++) {
        int rows = (p == 1 || p == 2) ? (y0 >> ch) : y0;
        src[p] = d->out->data[p] + (size_t)rows * d->out->linesize[p];
        ss[p] = d->out->linesize[p];
    }
    uint8_t *dp[1] = {dst + (size_t)y0 * dst_stride};
    int ds[1] = {dst_stride};
    sws_scale(s->sws[i], src, ss, 0, y1 - y0, dp, ds);
    return 0;
}

void ff_dec_end(FFDec *d) {
    av_frame_unref(d->out);
}

int ff_dec_decode(FFDec *d, const unsigned char *data, int len, unsigned char *dst, int dst_stride,
                  int dst_w, int dst_h, char *err, int err_cap) {
    int got = ff_dec_send(d, data, len, err, err_cap);
    if (got <= 0) return got;
    int n = ff_dec_begin(d, dst_w, dst_h, 1);
    if (n < 1) {
        ff_dec_end(d);
        if (err) snprintf(err, err_cap, "颜色转换失败");
        return -1;
    }
    for (int i = 0; i < n; i++) ff_dec_stripe(d, i, dst, dst_stride);
    ff_dec_end(d);
    return 1;
}

int ff_dec_presented(FFDec *d) {
    return d && d->presented;
}

int ff_dec_is_hw(FFDec *d) {
    return d && d->hw_last;
}

void ff_dec_close(FFDec *d) {
    if (!d) return;
    avcodec_free_context(&d->ctx);
    av_buffer_unref(&d->hwdev);
    av_frame_free(&d->sw);
    if (d->r) ff_render_close(d->r);
    av_frame_free(&d->frame);
    av_packet_free(&d->pkt);
    av_frame_free(&d->out);
    sws_freeContext(d->sws);
    stripes_free(&d->st);
    free(d);
}

int ff_probe_hw(int codec) {
    ff_apply_level();
    const char **names = hw_names(codec);
    int mask = 0;
    for (int i = 0; i < 3; i++) {
        int code = 0;
        AVCodecContext *c = enc_try(names[i], 640, 480, 30, 1000, AV_PIX_FMT_NV12, 0, &code);
        if (c) {
            mask |= 1 << i;
            avcodec_free_context(&c);
        }
    }
    return mask;
}

int ff_has_dav1d(void) {
    return avcodec_find_decoder_by_name("libdav1d") != NULL;
}

const char *ff_version(void) {
    return av_version_info();
}

/* ---- v1.28: encoding straight from the captured desktop texture ----
 * The DXGI duplicator copies each desktop frame into a BGRA texture on its
 * own D3D11 device (dxgishim); this encoder runs on that same device. A D3D11
 * video processor converts the texture to NV12 inside a frame of FFmpeg's
 * D3D11 frame pool, and NVENC / AMF / Quick Sync encode it from there: the
 * picture never leaves the graphics card. */

static const GUID eIID_ID3D11VideoDevice = {0x10ec4d5b, 0x975a, 0x4689, {0xb9, 0xe4, 0xd0, 0xaa, 0xc3, 0x0f, 0xe3, 0x33}};
static const GUID eIID_ID3D11VideoContext = {0x61f21c45, 0x3c0e, 0x4a74, {0x9c, 0xea, 0x67, 0x10, 0x0d, 0x9a, 0xd5, 0xe4}};

#define ENC_GPU_POOL 8

typedef struct FFEncGPU {
    AVBufferRef *hwdev;    /* D3D11VA device around the duplicator's device */
    AVBufferRef *frames;   /* NV12 D3D11 frames */
    AVBufferRef *qsvdev;   /* Quick Sync: derived device and frames */
    AVBufferRef *qsvframes;
    ID3D11Device *dev;
    ID3D11DeviceContext *ctx;
    ID3D11VideoDevice *vdev;
    ID3D11VideoContext *vctx;
    ID3D11VideoProcessorEnumerator *venum;
    ID3D11VideoProcessor *vp;
    ID3D11Texture2D *src;   /* newest input, kept for re-encoding */
    AVFrame *nv12;     /* pool frame (NV12, or BGRA in copy mode) */
    AVFrame *mapped;
    int bgra;          /* copy mode: the encoder converts BGRA itself */
    ID3D11Texture2D *mid; /* Quick Sync: NV12 render target, copied into the pool */
    int w, h;
    int shader;           /* convert with our shaders (else the video processor) */
    ID3D11VertexShader *vs;
    ID3D11PixelShader *psY, *psUV;
    ID3D11ShaderResourceView *srv;
    ID3D11Texture2D *srvTex; /* the texture srv views */
} FFEncGPU;

/* ---- v1.28 test7: BGRA -> NV12 with our own shaders ----
 * The D3D11 video processor point-samples chroma on Intel, which leaves
 * orange / green fringes on text edges. These shaders average each 2x2
 * block for U / V like the software path does, with the same BT.601
 * limited-range maths as swscale. Compiled at run time with
 * d3dcompiler_47.dll; without it the video processor is used. */
#include <d3dcompiler.h>

static const char enc_hlsl[] =
    "Texture2D<float4> src : register(t0);\n"
    "float4 vs(uint id : SV_VertexID) : SV_Position {\n"
    "  float2 p = float2((id << 1) & 2, id & 2);\n"
    "  return float4(p * float2(2, -2) + float2(-1, 1), 0, 1);\n"
    "}\n"
    "static const float3 KY = float3(0.256788, 0.504129, 0.097906);\n"
    "static const float3 KU = float3(-0.148223, -0.290993, 0.439216);\n"
    "static const float3 KV = float3(0.439216, -0.367788, -0.071427);\n"
    "float ps_y(float4 pos : SV_Position) : SV_Target {\n"
    "  float3 c = src.Load(int3(pos.xy, 0)).rgb;\n"
    "  return dot(c, KY) + 16.0 / 255.0;\n"
    "}\n"
    "float2 ps_uv(float4 pos : SV_Position) : SV_Target {\n"
    "  int2 p = int2(pos.xy) * 2;\n"
    "  float3 c = (src.Load(int3(p, 0)).rgb + src.Load(int3(p + int2(1, 0), 0)).rgb +\n"
    "              src.Load(int3(p + int2(0, 1), 0)).rgb + src.Load(int3(p + int2(1, 1), 0)).rgb) * 0.25;\n"
    "  return float2(dot(c, KU), dot(c, KV)) + 128.0 / 255.0;\n"
    "}\n";

typedef HRESULT(WINAPI *PFN_Compile)(LPCVOID, SIZE_T, LPCSTR, const D3D_SHADER_MACRO *, ID3DInclude *,
                                     LPCSTR, LPCSTR, UINT, UINT, ID3DBlob **, ID3DBlob **);

static ID3DBlob *sh_compile(PFN_Compile compile, const char *entry, const char *target) {
    ID3DBlob *code = NULL, *errs = NULL;
    HRESULT hr = compile(enc_hlsl, sizeof(enc_hlsl) - 1, "mxpyrd_enc", NULL, NULL, entry, target,
                         D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &code, &errs);
    if (errs) ID3D10Blob_Release(errs);
    return SUCCEEDED(hr) ? code : NULL;
}

/* Creates the three shaders on g->dev; 0 on success. */
static int sh_setup(FFEncGPU *g) {
    HMODULE m = LoadLibraryA("d3dcompiler_47.dll");
    PFN_Compile compile = m ? (PFN_Compile)(void *)GetProcAddress(m, "D3DCompile") : NULL;
    if (!compile) return -1;
    ID3DBlob *bvs = sh_compile(compile, "vs", "vs_4_0");
    ID3DBlob *by = sh_compile(compile, "ps_y", "ps_4_0");
    ID3DBlob *buv = sh_compile(compile, "ps_uv", "ps_4_0");
    int ok = bvs && by && buv &&
             SUCCEEDED(ID3D11Device_CreateVertexShader(g->dev, ID3D10Blob_GetBufferPointer(bvs), ID3D10Blob_GetBufferSize(bvs), NULL, &g->vs)) &&
             SUCCEEDED(ID3D11Device_CreatePixelShader(g->dev, ID3D10Blob_GetBufferPointer(by), ID3D10Blob_GetBufferSize(by), NULL, &g->psY)) &&
             SUCCEEDED(ID3D11Device_CreatePixelShader(g->dev, ID3D10Blob_GetBufferPointer(buv), ID3D10Blob_GetBufferSize(buv), NULL, &g->psUV));
    if (bvs) ID3D10Blob_Release(bvs);
    if (by) ID3D10Blob_Release(by);
    if (buv) ID3D10Blob_Release(buv);
    return ok ? 0 : -1;
}

static void sh_free(FFEncGPU *g) {
    if (g->srv) { ID3D11ShaderResourceView_Release(g->srv); g->srv = NULL; }
    if (g->vs) { ID3D11VertexShader_Release(g->vs); g->vs = NULL; }
    if (g->psY) { ID3D11PixelShader_Release(g->psY); g->psY = NULL; }
    if (g->psUV) { ID3D11PixelShader_Release(g->psUV); g->psUV = NULL; }
    g->srvTex = NULL;
}

/* Draws g->src into NV12 texture dst (array slice) with the shaders. */
static HRESULT sh_convert(FFEncGPU *g, ID3D11Texture2D *dst, UINT slice, int w, int h) {
    HRESULT hr;
    if (!g->srv || g->srvTex != g->src) {
        if (g->srv) ID3D11ShaderResourceView_Release(g->srv);
        g->srv = NULL;
        if (FAILED(hr = ID3D11Device_CreateShaderResourceView(g->dev, (ID3D11Resource *)g->src, NULL, &g->srv))) return hr;
        g->srvTex = g->src;
    }
    D3D11_TEXTURE2D_DESC dd;
    ID3D11Texture2D_GetDesc(dst, &dd);
    ID3D11RenderTargetView *rtY = NULL, *rtUV = NULL;
    D3D11_RENDER_TARGET_VIEW_DESC rd;
    memset(&rd, 0, sizeof(rd));
    if (dd.ArraySize > 1) {
        rd.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2DARRAY;
        rd.Texture2DArray.FirstArraySlice = slice;
        rd.Texture2DArray.ArraySize = 1;
    } else {
        rd.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2D;
    }
    rd.Format = DXGI_FORMAT_R8_UNORM;
    if (FAILED(hr = ID3D11Device_CreateRenderTargetView(g->dev, (ID3D11Resource *)dst, &rd, &rtY))) return hr;
    rd.Format = DXGI_FORMAT_R8G8_UNORM;
    if (FAILED(hr = ID3D11Device_CreateRenderTargetView(g->dev, (ID3D11Resource *)dst, &rd, &rtUV))) {
        ID3D11RenderTargetView_Release(rtY);
        return hr;
    }
    ID3D11DeviceContext *c = g->ctx;
    ID3D11DeviceContext_IASetInputLayout(c, NULL);
    ID3D11DeviceContext_IASetPrimitiveTopology(c, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_VSSetShader(c, g->vs, NULL, 0);
    ID3D11DeviceContext_RSSetState(c, NULL);
    ID3D11DeviceContext_OMSetBlendState(c, NULL, NULL, 0xffffffff);
    ID3D11DeviceContext_PSSetShaderResources(c, 0, 1, &g->srv);
    D3D11_VIEWPORT vp = {0, 0, (FLOAT)w, (FLOAT)h, 0, 1};
    ID3D11DeviceContext_RSSetViewports(c, 1, &vp);
    ID3D11DeviceContext_OMSetRenderTargets(c, 1, &rtY, NULL);
    ID3D11DeviceContext_PSSetShader(c, g->psY, NULL, 0);
    ID3D11DeviceContext_Draw(c, 3, 0);
    D3D11_VIEWPORT vp2 = {0, 0, (FLOAT)(w / 2), (FLOAT)(h / 2), 0, 1};
    ID3D11DeviceContext_RSSetViewports(c, 1, &vp2);
    ID3D11DeviceContext_OMSetRenderTargets(c, 1, &rtUV, NULL);
    ID3D11DeviceContext_PSSetShader(c, g->psUV, NULL, 0);
    ID3D11DeviceContext_Draw(c, 3, 0);
    ID3D11RenderTargetView *none = NULL;
    ID3D11ShaderResourceView *nosrv = NULL;
    ID3D11DeviceContext_OMSetRenderTargets(c, 1, &none, NULL);
    ID3D11DeviceContext_PSSetShaderResources(c, 0, 1, &nosrv);
    ID3D11RenderTargetView_Release(rtY);
    ID3D11RenderTargetView_Release(rtUV);
    return S_OK;
}


static void gpu_free(FFEncGPU *g) {
    if (!g) return;
    sh_free(g);
    av_frame_free(&g->nv12);
    av_frame_free(&g->mapped);
    if (g->mid) ID3D11Texture2D_Release(g->mid);
    if (g->src) ID3D11Texture2D_Release(g->src);
    if (g->vp) ID3D11VideoProcessor_Release(g->vp);
    if (g->venum) ID3D11VideoProcessorEnumerator_Release(g->venum);
    if (g->vctx) ID3D11VideoContext_Release(g->vctx);
    if (g->vdev) ID3D11VideoDevice_Release(g->vdev);
    av_buffer_unref(&g->qsvframes);
    av_buffer_unref(&g->qsvdev);
    av_buffer_unref(&g->frames);
    av_buffer_unref(&g->hwdev);
    if (g->ctx) ID3D11DeviceContext_Release(g->ctx);
    if (g->dev) ID3D11Device_Release(g->dev);
    free(g);
}

/* Device, frame pool and video processor for one encoder attempt. */
/* bgra = 0: NV12 frames written by the video processor (render targets);
 * bgra = 1: BGRA frames the captured texture is copied into, converted by
 * the encoder (NVENC / AMF), for drivers that refuse NV12 render targets. */
static FFEncGPU *gpu_setup(ID3D11Device *dev, int w, int h, int qsv, int bgra, char *err, int err_cap) {
    FFEncGPU *g = calloc(1, sizeof(FFEncGPU));
    HRESULT hr;
    g->dev = dev;
    ID3D11Device_AddRef(dev);
    ID3D11Device_GetImmediateContext(dev, &g->ctx);
    if (FAILED(hr = ID3D11Device_QueryInterface(dev, &eIID_ID3D11VideoDevice, (void **)&g->vdev)) ||
        FAILED(hr = ID3D11DeviceContext_QueryInterface(g->ctx, &eIID_ID3D11VideoContext, (void **)&g->vctx))) {
        if (err) snprintf(err, err_cap, "抓屏设备没有视频处理接口（0x%08lx）", (unsigned long)hr);
        gpu_free(g);
        return NULL;
    }
    g->hwdev = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
    AVHWDeviceContext *dc = (AVHWDeviceContext *)g->hwdev->data;
    AVD3D11VADeviceContext *hw = (AVD3D11VADeviceContext *)dc->hwctx;
    hw->device = dev;
    ID3D11Device_AddRef(dev);
    int r = av_hwdevice_ctx_init(g->hwdev);
    if (r < 0) {
        set_err(err, err_cap, "FFmpeg D3D11VA 设备初始化失败%s：%s", r, "");
        gpu_free(g);
        return NULL;
    }
    g->frames = av_hwframe_ctx_alloc(g->hwdev);
    AVHWFramesContext *fc = (AVHWFramesContext *)g->frames->data;
    fc->format = AV_PIX_FMT_D3D11;
    fc->sw_format = bgra ? AV_PIX_FMT_BGRA : AV_PIX_FMT_NV12;
    fc->width = w;
    fc->height = h;
    /* Quick Sync maps a fixed pool; the others take frames as they come. */
    fc->initial_pool_size = qsv ? ENC_GPU_POOL : 0;
    AVD3D11VAFramesContext *ff = (AVD3D11VAFramesContext *)fc->hwctx;
    /* Quick Sync wants decoder surfaces (a texture array); render targets
     * plus decoder were refused (E_INVALIDARG on Intel), so for it the
     * video processor writes a separate NV12 texture that is copied in. */
    ff->BindFlags = bgra ? 0 : qsv ? D3D11_BIND_DECODER : D3D11_BIND_RENDER_TARGET;
    g->bgra = bgra;
    if ((r = av_hwframe_ctx_init(g->frames)) < 0) {
        set_err(err, err_cap, bgra ? "创建 BGRA 显卡帧池失败%s：%s" : "创建 NV12 显卡帧池失败%s：%s", r, "");
        gpu_free(g);
        return NULL;
    }
    if (bgra) {
        g->nv12 = av_frame_alloc();
        g->mapped = av_frame_alloc();
        return g; /* no video processor needed */
    }
    if (qsv) {
        D3D11_TEXTURE2D_DESC td;
        memset(&td, 0, sizeof(td));
        td.Width = w;
        td.Height = h;
        td.MipLevels = 1;
        td.ArraySize = 1;
        td.Format = DXGI_FORMAT_NV12;
        td.SampleDesc.Count = 1;
        td.Usage = D3D11_USAGE_DEFAULT;
        td.BindFlags = D3D11_BIND_RENDER_TARGET;
        if (FAILED(hr = ID3D11Device_CreateTexture2D(dev, &td, NULL, &g->mid))) {
            if (err) snprintf(err, err_cap, "创建 NV12 中间纹理失败（0x%08lx）", (unsigned long)hr);
            gpu_free(g);
            return NULL;
        }
    }
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC cd;
    memset(&cd, 0, sizeof(cd));
    cd.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
    cd.InputWidth = w;
    cd.InputHeight = h;
    cd.OutputWidth = w;
    cd.OutputHeight = h;
    cd.InputFrameRate.Numerator = 60;
    cd.InputFrameRate.Denominator = 1;
    cd.OutputFrameRate = cd.InputFrameRate;
    cd.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
    if (FAILED(hr = ID3D11VideoDevice_CreateVideoProcessorEnumerator(g->vdev, &cd, &g->venum)) ||
        FAILED(hr = ID3D11VideoDevice_CreateVideoProcessor(g->vdev, g->venum, 0, &g->vp))) {
        if (err) snprintf(err, err_cap, "创建视频处理器失败（0x%08lx）", (unsigned long)hr);
        gpu_free(g);
        return NULL;
    }
    g->nv12 = av_frame_alloc();
    g->mapped = av_frame_alloc();
    g->w = w;
    g->h = h;
    g->shader = sh_setup(g) == 0;
    if (!g->shader) sh_free(g);
    return g;
}

FFEnc *ff_enc_open_gpu(int codec, int width, int height, int fps, int kbps, void *device,
                       char *name, int name_cap, char *err, int err_cap) {
    ff_apply_level();
    ff_log_hook(); /* FFmpeg's own reasons go into the error (v1.28) */
    if (!device || width <= 0 || height <= 0 || (width & 1) || (height & 1)) {
        if (err) snprintf(err, err_cap, "尺寸 %dx%d 不能直接用显卡编码", width, height);
        return NULL;
    }
    const char **names = hw_names(codec);
    char tried[480] = {0};
    for (int k = 0; k < 6; k++) {
        int i = k / 2, bgra = k % 2;
        const AVCodec *ac = avcodec_find_encoder_by_name(names[i]);
        if (!ac) continue;
        int qsv = strstr(names[i], "qsv") != NULL;
        /* Quick Sync turns BGRA into 4:4:4 (H.265): NV12 only. */
        if (qsv && bgra) continue;
        char gerr[160] = {0};
        FFEncGPU *g = gpu_setup((ID3D11Device *)device, width, height, qsv, bgra, gerr, sizeof(gerr));
        if (!g) {
            size_t n = strlen(tried);
            snprintf(tried + n, sizeof(tried) - n, "%s%s：%s", n ? "；" : "", names[i], gerr);
            continue;
        }
        AVCodecContext *c = avcodec_alloc_context3(ac);
        c->width = width;
        c->height = height;
        c->time_base = (AVRational){1, fps > 0 ? fps : 30};
        c->framerate = (AVRational){fps > 0 ? fps : 30, 1};
        c->bit_rate = (int64_t)kbps * 1000;
        c->rc_max_rate = c->bit_rate;
        c->rc_buffer_size = (int)(c->bit_rate / 3);
        c->gop_size = 600;
        c->max_b_frames = 0;
        c->sw_pix_fmt = bgra ? AV_PIX_FMT_BGRA : AV_PIX_FMT_NV12;
        enc_tune(c, names[i], 0);
        int r;
        if (qsv) {
            /* Quick Sync encodes QSV frames: map the D3D11 pool. */
            r = av_hwdevice_ctx_create_derived(&g->qsvdev, AV_HWDEVICE_TYPE_QSV, g->hwdev, 0);
            if (r >= 0) r = av_hwframe_ctx_create_derived(&g->qsvframes, AV_PIX_FMT_QSV, g->qsvdev, g->frames, AV_HWFRAME_MAP_DIRECT);
            if (r >= 0) {
                c->pix_fmt = AV_PIX_FMT_QSV;
                c->hw_frames_ctx = av_buffer_ref(g->qsvframes);
                r = avcodec_open2(c, ac, NULL);
            }
        } else {
            c->pix_fmt = AV_PIX_FMT_D3D11;
            c->hw_frames_ctx = av_buffer_ref(g->frames);
            r = avcodec_open2(c, ac, NULL);
        }
        if (r < 0) {
            char e[96] = {0};
            av_strerror(r, e, sizeof(e));
            size_t n = strlen(tried);
            snprintf(tried + n, sizeof(tried) - n, "%s%s%s：%s", n ? "；" : "", names[i], bgra ? "(BGRA)" : "", e);
            avcodec_free_context(&c);
            gpu_free(g);
            continue;
        }
        FFEnc *enc = calloc(1, sizeof(FFEnc));
        enc->ctx = c;
        enc->gpu = g;
        enc->pkt = av_packet_alloc();
        enc->width = width;
        enc->height = height;
        enc->fps = fps;
        enc->last_pts = -1;
        enc->in_fmt = AV_PIX_FMT_D3D11;
        enc->dyn_bitrate = strstr(names[i], "nvenc") != NULL;
        snprintf(name, name_cap, bgra ? "%s（显存直编，编码器转色）" : g->shader ? "%s（显存直编）" : "%s（显存直编，视频处理器转色）", names[i]);
        return enc;
    }
    if (err) snprintf(err, err_cap, "%s", tried[0] ? tried : "没有可用的硬件编码器");
    return NULL;
}

/* Converts src (BGRA, the duplicator's texture; NULL re-encodes the previous
 * one) into a pool frame and encodes it. Same results as ff_enc_encode. */
int ff_enc_encode_gpu(FFEnc *e, void *src, int force_key, unsigned char **out, int *out_len, int *key,
                      char *err, int err_cap) {
    *out = NULL;
    *out_len = 0;
    *key = 0;
    FFEncGPU *g = e->gpu;
    if (!g) return -1;
    if (src) {
        ID3D11Texture2D *t = (ID3D11Texture2D *)src;
        ID3D11Texture2D_AddRef(t);
        if (g->src) ID3D11Texture2D_Release(g->src);
        g->src = t;
    }
    if (!g->src) return 0;
    av_frame_unref(g->nv12);
    int r = av_hwframe_get_buffer(g->frames, g->nv12, 0);
    if (r < 0) {
        set_err(err, err_cap, "取显卡帧失败%s：%s", r, "");
        return -1;
    }
    ID3D11Texture2D *dst = (ID3D11Texture2D *)g->nv12->data[0];
    UINT slice = (UINT)(intptr_t)g->nv12->data[1];
    HRESULT hr;
    if (g->bgra) {
        /* Copy mode: the encoder converts the BGRA frame itself. */
        ID3D11DeviceContext_CopySubresourceRegion(g->ctx, (ID3D11Resource *)dst, slice, 0, 0, 0,
                                                  (ID3D11Resource *)g->src, 0, NULL);
        goto send;
    }
    ID3D11Texture2D *target = g->mid ? g->mid : dst;
    if (g->shader) {
        hr = sh_convert(g, target, g->mid ? 0 : slice, g->w, g->h);
        if (FAILED(hr)) {
            if (err) snprintf(err, err_cap, "显卡着色器转换失败（0x%08lx）", (unsigned long)hr);
            return -1;
        }
        goto converted;
    }
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC od;
    memset(&od, 0, sizeof(od));
    if (g->mid) {
        od.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
    } else {
        od.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2DARRAY;
        od.Texture2DArray.FirstArraySlice = slice;
        od.Texture2DArray.ArraySize = 1;
    }
    ID3D11VideoProcessorOutputView *ov = NULL;
    if (FAILED(hr = ID3D11VideoDevice_CreateVideoProcessorOutputView(g->vdev, (ID3D11Resource *)target, g->venum, &od, &ov))) {
        if (err) snprintf(err, err_cap, "创建输出视图失败（0x%08lx）", (unsigned long)hr);
        return -1;
    }
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC id;
    memset(&id, 0, sizeof(id));
    id.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
    ID3D11VideoProcessorInputView *iv = NULL;
    if (FAILED(hr = ID3D11VideoDevice_CreateVideoProcessorInputView(g->vdev, (ID3D11Resource *)g->src, g->venum, &id, &iv))) {
        ID3D11VideoProcessorOutputView_Release(ov);
        if (err) snprintf(err, err_cap, "创建输入视图失败（0x%08lx）", (unsigned long)hr);
        return -1;
    }
    /* RGB full range in, BT.601 limited out: what the software path
     * (swscale defaults) produces, so viewers decode the same colours. */
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE in, outcs;
    memset(&in, 0, sizeof(in));
    memset(&outcs, 0, sizeof(outcs));
    outcs.Nominal_Range = D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235;
    ID3D11VideoContext_VideoProcessorSetStreamColorSpace(g->vctx, g->vp, 0, &in);
    ID3D11VideoContext_VideoProcessorSetOutputColorSpace(g->vctx, g->vp, &outcs);
    ID3D11VideoContext_VideoProcessorSetStreamFrameFormat(g->vctx, g->vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
    ID3D11VideoContext_VideoProcessorSetStreamAutoProcessingMode(g->vctx, g->vp, 0, FALSE);
    D3D11_VIDEO_PROCESSOR_STREAM st;
    memset(&st, 0, sizeof(st));
    st.Enable = TRUE;
    st.pInputSurface = iv;
    hr = ID3D11VideoContext_VideoProcessorBlt(g->vctx, g->vp, ov, 0, 1, &st);
    ID3D11VideoProcessorInputView_Release(iv);
    ID3D11VideoProcessorOutputView_Release(ov);
    if (FAILED(hr)) {
        if (err) snprintf(err, err_cap, "显卡颜色转换失败（0x%08lx）", (unsigned long)hr);
        return -1;
    }
converted:
    if (g->mid) {
        ID3D11DeviceContext_CopySubresourceRegion(g->ctx, (ID3D11Resource *)dst, slice, 0, 0, 0,
                                                  (ID3D11Resource *)g->mid, 0, NULL);
    }
send:;
    AVFrame *f = g->nv12;
    if (g->qsvframes) {
        av_frame_unref(g->mapped);
        g->mapped->format = AV_PIX_FMT_QSV;
        g->mapped->hw_frames_ctx = av_buffer_ref(g->qsvframes);
        if ((r = av_hwframe_map(g->mapped, g->nv12, AV_HWFRAME_MAP_READ)) < 0) {
            set_err(err, err_cap, "映射到 Quick Sync 失败%s：%s", r, "");
            return -1;
        }
        f = g->mapped;
    }
    f->pts = e->pts++;
    f->pict_type = force_key ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    if (force_key) {
        f->flags |= AV_FRAME_FLAG_KEY;
    } else {
        f->flags &= ~AV_FRAME_FLAG_KEY;
    }
    r = avcodec_send_frame(e->ctx, f);
    if (r < 0 && r != AVERROR(EAGAIN)) {
        set_err(err, err_cap, "编码失败%s：%s", r, "");
        return -1;
    }
    int total = 0;
    for (;;) {
        r = avcodec_receive_packet(e->ctx, e->pkt);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) break;
        if (r < 0) {
            set_err(err, err_cap, "读取编码输出失败%s：%s", r, "");
            return -1;
        }
        if (total + e->pkt->size > e->out_cap) {
            int cap = (total + e->pkt->size) * 2;
            unsigned char *n = realloc(e->out, cap);
            if (!n) {
                av_packet_unref(e->pkt);
                return -1;
            }
            e->out = n;
            e->out_cap = cap;
        }
        memcpy(e->out + total, e->pkt->data, e->pkt->size);
        total += e->pkt->size;
        if (e->pkt->flags & AV_PKT_FLAG_KEY) *key = 1;
        if (e->pkt->pts != AV_NOPTS_VALUE) e->last_pts = e->pkt->pts;
        av_packet_unref(e->pkt);
    }
    if (total == 0) return 0;
    *out = e->out;
    *out_len = total;
    return 1;
}

int ff_enc_is_gpu(FFEnc *e) { return e && e->gpu != NULL; }
