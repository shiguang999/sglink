#ifndef MXPYRD_WASAPI_H
#define MXPYRD_WASAPI_H
#include <stdint.h>

typedef struct lr_cap lr_cap;
typedef struct lr_ren lr_ren;

int lr_com_init(void);
/* Default playback device ID (UTF-16, NUL terminated) into buf. */
int lr_default_id(uint16_t *buf, int len);
int lr_cap_open(lr_cap **out, int *rate, int *ch, int *kind, uint16_t *id, int idlen);
int lr_cap_read(lr_cap *c, uint8_t *buf, int cap_frames, int *frames);
void lr_cap_close(lr_cap *c);
int lr_ren_open(lr_ren **out, int *rate, int *ch, int *kind, int *buf_frames);
int lr_ren_padding(lr_ren *r, int *pad);
int lr_ren_write(lr_ren *r, const uint8_t *data, int frames, int bpf);
void lr_ren_close(lr_ren *r);
int lr_set_mute(int on, int *prev);
#endif
