#ifndef MXPYRD_DXGI_DUP_H
#define MXPYRD_DXGI_DUP_H

#include <windows.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct MxpyrdDup MxpyrdDup;

/* Return codes of mxpyrd_dup_capture. */
#define MXPYRD_DUP_FRAME 1
#define MXPYRD_DUP_IDLE 0
#define MXPYRD_DUP_ERROR (-1)
#define MXPYRD_DUP_LOST (-2)

/* 1 when Desktop Duplication can be used at all (Windows 8 / Server 2012+). */
int mxpyrd_dup_supported(void);

/* Number of display outputs across all adapters. */
int mxpyrd_dup_output_count(void);

/* Desktop rectangle of one output. Returns 1 on success. */
int mxpyrd_dup_output_rect(int index, int *left, int *top, int *right, int *bottom);

/* Create a duplicator for output `index`. On failure returns NULL and writes a
 * short ASCII message into err. */
MxpyrdDup *mxpyrd_dup_create(int index, char *err, int err_cap);
void mxpyrd_dup_destroy(MxpyrdDup *d);
int mxpyrd_dup_size(MxpyrdDup *d, int *w, int *h);

/* Acquire one frame and copy it into dst (BGRA, dst_stride bytes per row).
 * dirty receives the changed rectangles in output pixel coordinates, valid
 * until the next call. */
int mxpyrd_dup_capture(MxpyrdDup *d,
                      unsigned char *dst, int dst_cap, int dst_stride,
                      int *out_w, int *out_h,
                      int timeout_ms,
                      RECT *dirty, int dirty_cap, int *dirty_count);

/* v1.28: with gpu set, mxpyrd_dup_capture copies each frame into a BGRA
 * texture on the duplicator's device (dst is not written) and
 * mxpyrd_dup_gpu_texture returns it with the device. */
void mxpyrd_dup_set_gpu(MxpyrdDup *d, int on);
void *mxpyrd_dup_gpu_texture(MxpyrdDup *d, void **device);

#ifdef __cplusplus
}
#endif

#endif
