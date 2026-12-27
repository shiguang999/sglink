/* SPDX-License-Identifier: AGPL-3.0-or-later
 * SgLink C ABI (hand-maintained; keep in sync with packages/platform/sglink-ffi/src/lib.rs).
 *
 * Conventions: i32 returns 0 on success, 1 = would block / no data,
 * negative = error (-1 invalid arg, -2 protocol, -3 state, -4 buffer too small,
 * -5 transport).
 */
#ifndef SGLINK_H
#define SGLINK_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Interconnect link over a caller-owned connected socket fd (Unix). */
int32_t sglink_link_open(const char *host, uint16_t port); /* returns fd or <0 */
int32_t sglink_link_close(int32_t fd);
int32_t sglink_link_handshake(int32_t fd, uint32_t role, const char *device_id_hex,
                              const char *name);
int32_t sglink_link_handshake_responder(int32_t fd, uint32_t role, const char *device_id_hex,
                                        const char *name);
/* 经中继连接对端：连接中继 → 声明房间 → 互联握手，返回可用 fd（负值失败）。 */
#if !defined(_WIN32)
/* 经服务器连接（跨网）：目前仅 POSIX 实现（fd 版本），Windows 端由 Rust UI 直接调用。 */
int32_t sglink_link_open_relay(const char *relay_address, const char *room,
                               const char *device_id_hex, const char *name);
#endif

int32_t sglink_link_send_clipboard(int32_t fd, const char *text);

/* 发送一条反向控制输入事件（kind: 0=Tap 1=Swipe 2=Key）。 */
#if defined(_WIN32)
int32_t sglink_link_send_input(uint64_t handle, uint32_t kind, float a, float b, float c,
                               float d, uint64_t extra);
#else
int32_t sglink_link_send_input(int32_t fd, uint32_t kind, float a, float b, float c, float d,
                               uint64_t extra);
#endif

/* 发送一条聊天消息（纯文本）。 */
#if defined(_WIN32)
int32_t sglink_link_send_chat(uint64_t handle, const char *sender, const char *body,
                              uint64_t sent_at_ms);
#else
int32_t sglink_link_send_chat(int32_t fd, const char *sender, const char *body,
                              uint64_t sent_at_ms);
#endif

/* 发送一帧镜像媒体数据（H.264 Annex-B，codec=1，flags bit0=关键帧）。 */
#if defined(_WIN32)
int32_t sglink_link_send_media(uint64_t handle, uint32_t codec, uint32_t flags,
                               uint16_t width, uint16_t height, uint64_t pts_ms,
                               const uint8_t *payload, size_t payload_len);
#else
int32_t sglink_link_send_media(int32_t fd, uint32_t codec, uint32_t flags,
                               uint16_t width, uint16_t height, uint64_t pts_ms,
                               const uint8_t *payload, size_t payload_len);
#endif
int32_t sglink_link_send_notification(int32_t fd, const char *app, const char *title,
                                      const char *body, uint64_t posted_at_ms);
int32_t sglink_link_send_battery(int32_t fd, uint32_t level_percent, uint32_t charging);
int32_t sglink_link_poll(int32_t fd, uint32_t *out_kind, char *out_text, size_t text_cap,
                         int32_t *out_number);
int32_t sglink_link_send_file(int32_t fd, const char *path);

/* QUIC link (id-based registry). */
int32_t sglink_quic_open(const char *host, uint16_t port);
int32_t sglink_quic_handshake(int32_t id, uint32_t role, const char *device_id_hex, const char *name);
int32_t sglink_quic_accept(uint16_t port, uint32_t role, const char *device_id_hex, const char *name);
int32_t sglink_quic_send_clipboard(int32_t id, const char *text);
int32_t sglink_quic_send_battery(int32_t id, uint32_t level, uint32_t charging);
int32_t sglink_quic_send_notification(int32_t id, const char *app, const char *title,
                                      const char *body, uint64_t posted_at_ms);
int32_t sglink_quic_poll(int32_t id, uint32_t *out_kind, char *out_text, size_t text_cap,
                         int32_t *out_number);
int32_t sglink_quic_close(int32_t id);
int32_t sglink_link_recv_file(int32_t fd, const char *save_dir, char *out_path,
                              size_t path_cap, uint64_t *out_size);

typedef struct SglinkDevice SglinkDevice;
typedef struct SglinkSession SglinkSession;

/* Transport callbacks supplied by the native shell. */
typedef int32_t (*sglink_send_fn)(void *user, const uint8_t *data, size_t len);
typedef int32_t (*sglink_recv_fn)(void *user, uint8_t *buf, size_t cap, size_t *out_len);

typedef struct SglinkCallbacks {
  void *user;
  sglink_send_fn send; /* 0 ok, <0 error */
  sglink_recv_fn recv; /* 0 frame, 1 would block, <0 error */
} SglinkCallbacks;

/* Scope bits for sglink_session_accept_interactive(). */
#define SGLINK_SCOPE_VIEW 0x01u
#define SGLINK_SCOPE_CONTROL 0x02u
#define SGLINK_SCOPE_FILES 0x04u
#define SGLINK_SCOPE_CLIPBOARD 0x08u
#define SGLINK_SCOPE_AUDIO 0x10u

/* Session states. */
#define SGLINK_STATE_INIT 0
#define SGLINK_STATE_HANDSHAKING 1
#define SGLINK_STATE_ACTIVE 2
#define SGLINK_STATE_CLOSED 3

const char *sglink_ffi_version(void);

SglinkDevice *sglink_device_create(void);
void sglink_device_destroy(SglinkDevice *device);
SglinkDevice *sglink_device_from_seed(const uint8_t *seed); /* 32-byte seed */
int32_t sglink_device_seed(const SglinkDevice *device, uint8_t *out, size_t out_len);
int32_t sglink_device_public_key(const SglinkDevice *device, uint8_t *out, size_t out_len);
int32_t sglink_device_id_hex(const SglinkDevice *device, char *out, size_t out_len);
int32_t sglink_device_sign(const SglinkDevice *device, const uint8_t *message,
                           size_t message_len, uint8_t *out_sig, size_t out_sig_len);
int32_t sglink_ticket_verify_bearer(const uint8_t *host_public_key, const uint8_t *ticket_cbor,
                                    size_t ticket_len, uint64_t now_unix, uint32_t *out_scope_bits,
                                    uint64_t *out_expires_at, char *out_ticket_id_hex, size_t id_cap,
                                    char *out_peer_id_hex, size_t peer_cap);

int32_t sglink_ticket_verify(const uint8_t *host_public_key, const uint8_t *ticket_cbor,
                             size_t ticket_len, const char *peer_id_hex, uint64_t now_unix,
                             uint32_t *out_scope_bits, uint64_t *out_expires_at,
                             char *out_ticket_id_hex, size_t id_cap);

int32_t sglink_ticket_issue(const SglinkDevice *device, const char *peer_id_hex,
                            uint32_t scope_bits, uint32_t ttl_seconds, const char *label,
                            uint8_t *out, size_t cap, size_t *out_len,
                            char *out_ticket_id_hex, size_t id_cap);

SglinkSession *sglink_session_create(const SglinkCallbacks *callbacks);
void sglink_session_destroy(SglinkSession *session);
int32_t sglink_session_state(const SglinkSession *session);

int32_t sglink_session_send_hello(SglinkSession *session, const uint8_t *device_key,
                                  const char *caps_csv, const char *device_name);
int32_t sglink_session_accept_hello(SglinkSession *session);
int32_t sglink_session_accept_interactive(SglinkSession *session, const char *peer_id_hex,
                                          uint32_t scope_bits);
int32_t sglink_session_send_ticket(SglinkSession *session, const uint8_t *ticket_cbor,
                                   size_t ticket_len);
int32_t sglink_session_accept_ticket(SglinkSession *session, const uint8_t *host_public_key,
                                     const char *peer_id_hex, uint64_t now_unix);

int32_t sglink_session_send_frame(SglinkSession *session, uint32_t stream, uint32_t flags,
                                  const uint8_t *data, size_t data_len);
int32_t sglink_session_recv_frame(SglinkSession *session, uint8_t *out, size_t cap,
                                  size_t *out_len, uint32_t *out_stream, uint32_t *out_flags);
uint64_t sglink_session_next_request_id(SglinkSession *session);

int32_t sglink_encode_hello(const uint8_t *device_key, const char *caps_csv,
                            const char *device_name, uint8_t *out, size_t cap, size_t *out_len);
int32_t sglink_interconnect_encode_file_offer(const char *name, uint64_t size, const char *blake3_hex,
                                              uint8_t *out, size_t cap, size_t *out_len);
int32_t sglink_interconnect_decode_file_offer(const uint8_t *data, size_t data_len, char *out_name,
                                              size_t name_cap, uint64_t *out_size, char *out_hash,
                                              size_t hash_cap);
int32_t sglink_interconnect_encode_notification(const char *app, const char *title, const char *body,
                                                uint64_t posted_at_ms, uint8_t *out, size_t cap,
                                                size_t *out_len);

int32_t sglink_interconnect_encode_hello(uint32_t role, const char *device_id_hex,
                                         const char *name, uint8_t *out, size_t cap,
                                         size_t *out_len);
int32_t sglink_interconnect_decode_hello(const uint8_t *data, size_t data_len, uint32_t *out_role,
                                         char *out_device_id_hex, size_t device_cap, char *out_name,
                                         size_t name_cap, uint32_t *out_settings_bits,
                                         uint32_t *out_phone_bits);

int32_t sglink_interconnect_encode_discovery(uint32_t role, const char *device_id_hex,
                                             const char *name, uint16_t port, uint8_t *out,
                                             size_t cap, size_t *out_len);
int32_t sglink_interconnect_decode_discovery(const uint8_t *data, size_t data_len,
                                             uint32_t *out_role, char *out_device_id_hex,
                                             size_t device_cap, char *out_name, size_t name_cap,
                                             uint16_t *out_port);

int32_t sglink_interconnect_encode_clipboard(const char *text, uint8_t *out, size_t cap,
                                             size_t *out_len);
int32_t sglink_interconnect_decode_clipboard(const uint8_t *data, size_t data_len,
                                             char *out_text, size_t text_cap);

int32_t sglink_decode_hello(const uint8_t *data, size_t data_len, uint32_t *out_protocol,
                            uint32_t *out_min_protocol, uint8_t *out_device_key,
                            char *out_caps_csv, size_t caps_cap, char *out_name, size_t name_cap);


/* ---- P2P（打洞 + QUIC）会话：事件轮询接口 ---- */
int32_t sglink_p2p_listen(const char *server, const char *room, const char *device_id,
                          const char *name);
int32_t sglink_p2p_call(const char *server, const char *room, const char *device_id,
                        const char *name);
int32_t sglink_p2p_poll(int32_t id, uint32_t *out_kind, char *out_text, size_t text_cap,
                        int32_t *out_number);
int32_t sglink_p2p_send_chat(int32_t id, const char *sender, const char *body,
                             uint64_t sent_at_ms);
int32_t sglink_p2p_send_input(int32_t id, uint32_t kind, float a, float b, float c, float d,
                              uint64_t extra);
int32_t sglink_p2p_close(int32_t id);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* SGLINK_H */
