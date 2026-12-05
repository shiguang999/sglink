//go:build windows && cgo && ffmpeg

#include "ff_rec.h"

#include <stdio.h>
#include <string.h>
#include <wchar.h>

#include <libavcodec/avcodec.h>
#include <libavcodec/bsf.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/opt.h>

#define REC_RATE 48000

struct FFRec {
    AVFormatContext *oc;
    AVStream *vs, *as;
    AVCodecContext *ac;
    AVFrame *af;
    AVPacket *pkt;
    FILE *f;               /* opened with _wfopen: FFmpeg's own open fails on some non-ASCII paths */
    unsigned char *iobuf;
    int af_fill;           /* samples in af */
    int64_t a_pts;         /* next audio pts, samples */
    int a_started;
    int64_t v_last;        /* last video pts, ms */
};

static enum AVCodecID codec_id(int codec) {
    switch (codec) {
    case 1: return AV_CODEC_ID_H264;
    case 2: return AV_CODEC_ID_HEVC;
    case 3: return AV_CODEC_ID_AV1;
    }
    return AV_CODEC_ID_NONE;
}

static int io_write(void *opaque, const uint8_t *buf, int n) {
    FILE *f = opaque;
    return fwrite(buf, 1, n, f) == (size_t)n ? n : AVERROR(EIO);
}

static int64_t io_seek(void *opaque, int64_t off, int whence) {
    FILE *f = opaque;
    if (whence == AVSEEK_SIZE) {
        int64_t cur = _ftelli64(f);
        if (_fseeki64(f, 0, SEEK_END) != 0) return -1;
        int64_t size = _ftelli64(f);
        _fseeki64(f, cur, SEEK_SET);
        return size;
    }
    if (_fseeki64(f, off, whence & ~AVSEEK_FORCE) != 0) return -1;
    return _ftelli64(f);
}

static void set_err(char *err, int cap, const char *what, int code) {
    char buf[128] = "";
    if (code < 0) av_strerror(code, buf, sizeof(buf));
    snprintf(err, cap, "%s%s%s", what, buf[0] ? "：" : "", buf);
}

int ff_extradata(int codec, const unsigned char *pkt, int len, unsigned char *out, int cap) {
    enum AVCodecID id = codec_id(codec);
    if (id == AV_CODEC_ID_NONE || len <= 0) return -1;
    const AVBitStreamFilter *f = av_bsf_get_by_name("extract_extradata");
    if (!f) return -1;
    AVBSFContext *b = NULL;
    if (av_bsf_alloc(f, &b) < 0) return -1;
    b->par_in->codec_id = id;
    b->par_in->codec_type = AVMEDIA_TYPE_VIDEO;
    int ret = -1;
    AVPacket *p = av_packet_alloc();
    if (!p || av_bsf_init(b) < 0 || av_new_packet(p, len) < 0) goto done;
    memcpy(p->data, pkt, len);
    if (av_bsf_send_packet(b, p) < 0) goto done;
    if (av_bsf_receive_packet(b, p) < 0) goto done;
    size_t sz = 0;
    uint8_t *sd = av_packet_get_side_data(p, AV_PKT_DATA_NEW_EXTRADATA, &sz);
    if (!sd || sz == 0) {
        ret = 0;
    } else if ((int)sz <= cap) {
        memcpy(out, sd, sz);
        ret = (int)sz;
    }
done:
    av_packet_free(&p);
    av_bsf_free(&b);
    return ret;
}

static int write_audio_frame(FFRec *r, AVFrame *fr) {
    int ret = avcodec_send_frame(r->ac, fr);
    if (ret < 0) return ret;
    for (;;) {
        ret = avcodec_receive_packet(r->ac, r->pkt);
        if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF) return 0;
        if (ret < 0) return ret;
        r->pkt->stream_index = r->as->index;
        av_packet_rescale_ts(r->pkt, r->ac->time_base, r->as->time_base);
        ret = av_interleaved_write_frame(r->oc, r->pkt);
        if (ret < 0) return ret;
    }
}

FFRec *ff_rec_open(const wchar_t *path, int codec, int width, int height, const unsigned char *key, int keylen,
                   int audio, char *err, int err_cap) {
    enum AVCodecID id = codec_id(codec);
    if (id == AV_CODEC_ID_NONE) {
        set_err(err, err_cap, "不支持录制这种画面编码", 0);
        return NULL;
    }
    unsigned char extra[4096];
    int en = ff_extradata(codec, key, keylen, extra, sizeof(extra));
    if (en <= 0) {
        set_err(err, err_cap, "关键帧里没有编码参数", 0);
        return NULL;
    }
    FFRec *r = av_mallocz(sizeof(*r));
    if (!r) return NULL;
    int ret = avformat_alloc_output_context2(&r->oc, NULL, "mp4", NULL);
    if (ret < 0) {
        set_err(err, err_cap, "无法创建 MP4", ret);
        goto fail;
    }
    r->vs = avformat_new_stream(r->oc, NULL);
    if (!r->vs) goto fail;
    r->vs->time_base = (AVRational){1, 1000};
    AVCodecParameters *vp = r->vs->codecpar;
    vp->codec_type = AVMEDIA_TYPE_VIDEO;
    vp->codec_id = id;
    vp->width = width;
    vp->height = height;
    vp->extradata = av_mallocz(en + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!vp->extradata) goto fail;
    memcpy(vp->extradata, extra, en);
    vp->extradata_size = en;

    if (audio) {
        const AVCodec *enc = avcodec_find_encoder(AV_CODEC_ID_AAC);
        r->ac = enc ? avcodec_alloc_context3(enc) : NULL;
        if (!r->ac) goto noaudio;
        r->ac->sample_rate = REC_RATE;
        r->ac->sample_fmt = AV_SAMPLE_FMT_FLTP;
        av_channel_layout_default(&r->ac->ch_layout, 2);
        r->ac->bit_rate = 128000;
        r->ac->time_base = (AVRational){1, REC_RATE};
        r->ac->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
        if (avcodec_open2(r->ac, enc, NULL) < 0) goto noaudio;
        r->as = avformat_new_stream(r->oc, NULL);
        if (!r->as) goto noaudio;
        r->as->time_base = (AVRational){1, REC_RATE};
        avcodec_parameters_from_context(r->as->codecpar, r->ac);
        r->af = av_frame_alloc();
        if (!r->af) goto noaudio;
        r->af->nb_samples = r->ac->frame_size;
        r->af->format = AV_SAMPLE_FMT_FLTP;
        av_channel_layout_copy(&r->af->ch_layout, &r->ac->ch_layout);
        if (av_frame_get_buffer(r->af, 0) < 0) goto noaudio;
        goto audiook;
    noaudio:
        /* A video-only file beats no file. */
        avcodec_free_context(&r->ac);
        av_frame_free(&r->af);
        r->as = NULL; /* a half-made stream stays in oc without data */
    }
audiook:
    r->pkt = av_packet_alloc();
    if (!r->pkt) goto fail;
    r->f = _wfopen(path, L"wb");
    if (!r->f) {
        set_err(err, err_cap, "无法创建文件", 0);
        goto fail;
    }
    r->iobuf = av_malloc(65536);
    if (!r->iobuf) goto fail;
    r->oc->pb = avio_alloc_context(r->iobuf, 65536, 1, r->f, NULL, io_write, io_seek);
    if (!r->oc->pb) goto fail;
    r->iobuf = NULL; /* owned by pb now */
    r->oc->flags |= AVFMT_FLAG_CUSTOM_IO;
    AVDictionary *opts = NULL;
    av_dict_set(&opts, "movflags", "+empty_moov+default_base_moof", 0);
    av_dict_set(&opts, "frag_duration", "1000000", 0);
    ret = avformat_write_header(r->oc, &opts);
    av_dict_free(&opts);
    if (ret < 0) {
        set_err(err, err_cap, "写 MP4 头失败", ret);
        goto fail;
    }
    r->v_last = -1;
    return r;
fail:
    if (r->oc && r->oc->pb) avio_context_free(&r->oc->pb);
    av_free(r->iobuf);
    if (r->f) fclose(r->f);
    avformat_free_context(r->oc);
    avcodec_free_context(&r->ac);
    av_frame_free(&r->af);
    av_packet_free(&r->pkt);
    av_free(r);
    return NULL;
}

int ff_rec_video(FFRec *r, const unsigned char *data, int len, int64_t ms, int key) {
    if (!r || len <= 0) return -1;
    if (ms <= r->v_last) ms = r->v_last + 1;
    r->v_last = ms;
    AVPacket *p = r->pkt;
    if (av_new_packet(p, len) < 0) return -1;
    memcpy(p->data, data, len);
    p->pts = p->dts = ms;
    p->stream_index = r->vs->index;
    if (key) p->flags |= AV_PKT_FLAG_KEY;
    av_packet_rescale_ts(p, (AVRational){1, 1000}, r->vs->time_base);
    return av_interleaved_write_frame(r->oc, p) < 0 ? -1 : 0;
}

static int push_samples(FFRec *r, const float *pcm, int frames) {
    while (frames > 0) {
        if (av_frame_make_writable(r->af) < 0) return -1;
        int n = r->af->nb_samples - r->af_fill;
        if (n > frames) n = frames;
        float *L = (float *)r->af->data[0] + r->af_fill;
        float *R = (float *)r->af->data[1] + r->af_fill;
        for (int i = 0; i < n; i++) {
            L[i] = pcm ? pcm[2 * i] : 0;
            R[i] = pcm ? pcm[2 * i + 1] : 0;
        }
        if (pcm) pcm += 2 * n;
        frames -= n;
        r->af_fill += n;
        if (r->af_fill == r->af->nb_samples) {
            r->af->pts = r->a_pts;
            r->a_pts += r->af_fill;
            r->af_fill = 0;
            if (write_audio_frame(r, r->af) < 0) return -1;
        }
    }
    return 0;
}

int ff_rec_audio(FFRec *r, const float *pcm, int frames, int64_t ms) {
    if (!r || !r->as || frames <= 0) return -1;
    int64_t at = ms * (REC_RATE / 1000);
    if (!r->a_started) {
        r->a_started = 1;
        r->a_pts = at;
    } else {
        /* Silence for gaps (sound paused, lost packets) so the sound stays
         * in step with the picture; small jitter is ignored. */
        int64_t queued = r->a_pts + r->af_fill;
        int64_t gap = at - queued;
        if (gap > REC_RATE / 5) {
            if (gap > 10LL * REC_RATE) gap = 10LL * REC_RATE;
            if (push_samples(r, NULL, (int)gap) < 0) return -1;
        }
    }
    return push_samples(r, pcm, frames);
}

int ff_rec_close(FFRec *r) {
    if (!r) return 0;
    int ret = 0;
    if (r->ac) {
        if (r->af_fill > 0) {
            /* Pad the last frame with silence. */
            push_samples(r, NULL, r->af->nb_samples - r->af_fill);
        }
        write_audio_frame(r, NULL);
    }
    if (av_write_trailer(r->oc) < 0) ret = -1;
    avio_flush(r->oc->pb);
    avio_context_free(&r->oc->pb);
    if (fclose(r->f) != 0) ret = -1;
    avformat_free_context(r->oc);
    avcodec_free_context(&r->ac);
    av_frame_free(&r->af);
    av_packet_free(&r->pkt);
    av_free(r);
    return ret;
}
