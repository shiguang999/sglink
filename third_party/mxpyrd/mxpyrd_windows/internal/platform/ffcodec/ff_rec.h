#ifndef MXPYRD_FF_REC_H
#define MXPYRD_FF_REC_H

#include <stdint.h>
#include <wchar.h>

/* v1.25 session recording: the viewer writes the received H.264 / H.265 /
 * AV1 packets into an MP4 as they are (no re-encoding) and, optionally, the
 * decoded remote sound as AAC. Fragmented MP4 (1 s fragments), so a crash
 * loses at most the last second. Timestamps are milliseconds since the
 * recording started. */
typedef struct FFRec FFRec;

/* ff_extradata copies the codec configuration (SPS/PPS/VPS, or the AV1
 * sequence header) found in a keyframe into out; returns its size, 0 when
 * the packet carries none, -1 on error or when out is too small. */
int ff_extradata(int codec, const unsigned char *pkt, int len, unsigned char *out, int cap);

/* path is UTF-16 (Windows). key is the first keyframe (codec configuration source). */
FFRec *ff_rec_open(const wchar_t *path, int codec, int width, int height, const unsigned char *key, int keylen,
                   int audio, char *err, int err_cap);
int ff_rec_video(FFRec *r, const unsigned char *data, int len, int64_t ms, int key);
/* pcm: interleaved float stereo 48 kHz, frames samples per channel. */
int ff_rec_audio(FFRec *r, const float *pcm, int frames, int64_t ms);
int ff_rec_close(FFRec *r);

#endif
