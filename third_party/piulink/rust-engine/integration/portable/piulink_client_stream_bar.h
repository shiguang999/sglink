#ifndef PIULINK_CLIENT_STREAM_BAR_H
#define PIULINK_CLIENT_STREAM_BAR_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    PL_STREAM_BAR_NONE = 0,
    PL_STREAM_BAR_MENU = 1,
    PL_STREAM_BAR_DISCONNECT = 2,
    PL_STREAM_MENU_FULLSCREEN = 1,
    PL_STREAM_MENU_STATISTICS = 2,
    PL_STREAM_MENU_MUTE = 3,
    PL_STREAM_MENU_MINIMIZE = 4,
    PL_STREAM_MENU_CURSOR = 5,
    PL_STREAM_MENU_DISPLAY_MODE = 6,
    PL_STREAM_MENU_BITRATE = 7,
    PL_STREAM_MENU_DISCONNECT = 8,
};

typedef struct {
    bool chinese;
    bool fullscreen;
    bool stats;
    bool muted;
    bool local_cursor_available;
    bool live_display;
    int32_t ceiling_kbps;
    int32_t requested_kbps;
    int32_t applied_kbps;
    bool can_restore_auto;
    bool auto_active;
} PlStreamMenuState;

typedef struct {
    int32_t kind;
    int32_t value;
} PlStreamMenuAction;

typedef bool (*PlStreamMenuTick)(void* context);

int32_t pl_client_stream_bar_width(void);
int32_t pl_client_stream_bar_height(void);
int32_t pl_client_stream_bar_hit(int32_t window_width, int32_t x, int32_t y);
bool pl_client_stream_bar_draw(uint32_t* pixels, size_t pixel_count, bool chinese);
PlStreamMenuAction pl_client_stream_menu_show(void* window, const PlStreamMenuState* state,
                                              PlStreamMenuTick tick, void* context);
void pl_client_stream_display_reset(void);
bool pl_client_stream_display_menu_update(const uint8_t* data, size_t len);
void pl_client_stream_display_queue(int32_t value);
int32_t pl_client_stream_display_take(void);
bool pl_client_stream_display_finish(bool applied);

#ifdef __cplusplus
}
#endif

#endif
