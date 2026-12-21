#ifndef AXON_LAB_H
#define AXON_LAB_H
#include <stddef.h>
#include <stdint.h>

#define AXON_LAB_MAX_TEXT_BYTES 160

// Fresh, synthetic two-node session; blocks. Call on a background thread.
// Non-overlapping buffers must be valid for the indicated byte lengths.
// Returns the positive reply byte count, or -1 invalid input/buffer,
// -2 deadline, -3 unconfirmed transport/endpoint, -4 internal failure.
// No bytes are written on failure. No pointer is retained; no NUL terminator.
int32_t axon_lab_exchange(const uint8_t *text, size_t text_len,
                         uint8_t *reply, size_t reply_cap);
// Owned synthetic lab session. Serialize calls on a background executor.
#define AXON_SESSION_SNAPSHOT_CAP 10563
#define AXON_SESSION_CONNECT 1
#define AXON_SESSION_DISCONNECT 2
#define AXON_SESSION_SEND 3
#define AXON_SESSION_RETRY 4
#define AXON_SESSION_CUT_LOCAL_TRANSPORT 5 /* lab fault; keeps the online intent */
typedef struct AxonLabSession AxonLabSession;
AxonLabSession *axon_session_open(void);
// Existing app-private root (UTF-8, not NUL-terminated). Owns peer-a and peer-b
// journals. NULL on invalid/busy/corrupt storage.
AxonLabSession *axon_session_open_local(const uint8_t *path, size_t len);
void axon_session_close(AxonLabSession *session);
// Side 0=A / 1=B. SEND arg=1 withholds the first app receipt (synthetic fault).
// Simulator fault build only: arg=2 parks before rename, arg=3 after rename.
// RETRY arg=previous unconfirmed ID. SEND/RETRY return ID, not delivery status.
// CONNECT/DISCONNECT return 0 on success. Negative errors match exchange; -5 full, -6 storage.
int32_t axon_session_command(const AxonLabSession *session, uint8_t op, uint8_t side,
                            uint8_t arg, const uint8_t *text, size_t len);
// Returns bytes: [connected, A inbox count, B inbox count], then repeated
// [sender, id, status, admitted, text byte count, UTF-8 text].
// Status: 0 pending, 1 unconfirmed, 2 accepted. Cap must be at least the constant above.
int32_t axon_session_snapshot(const AxonLabSession *session, uint8_t *out, size_t cap);
// A provisioned peer uses only its own journal and a loopback transport.
#define AXON_DEMO_PEER_PORT 49163
typedef struct AxonPeerHandle AxonPeerHandle;
AxonPeerHandle *axon_peer_open(const uint8_t *path, size_t len, uint8_t server, uint16_t port);
void axon_peer_close(AxonPeerHandle *handle);
int32_t axon_peer_command(const AxonPeerHandle *handle, uint8_t op, uint8_t id, const uint8_t *text, size_t len);
int32_t axon_peer_snapshot(const AxonPeerHandle *handle, uint8_t *out, size_t cap);
// Foreground DNS-SD variant. Addresses are numeric IPv4 in network byte order.
int32_t axon_nearby_identity(const uint8_t *path, size_t len, uint8_t *out);
AxonPeerHandle *axon_nearby_open(const uint8_t *path, size_t len, const uint8_t *peer, uint32_t local, uint32_t remote, uint8_t prefix);
int32_t axon_nearby_history(const uint8_t *path, size_t len, const uint8_t *peer, uint8_t *out, size_t cap);
// One serial owner per GATT connection. Default ATT payload: exactly up to 20 bytes.
typedef struct AxonBlePort AxonBlePort;
AxonBlePort *axon_ble_open(const uint8_t *path, size_t len, const uint8_t *verified_pin_or_null);
void axon_ble_close(AxonBlePort *p);
int32_t axon_ble_ingest(AxonBlePort *p, const uint8_t *chunk, size_t n);
int32_t axon_ble_take(AxonBlePort *p, uint8_t *chunk, size_t cap);
int32_t axon_ble_auth(AxonBlePort *p, uint8_t accept);
int32_t axon_ble_phase(AxonBlePort *p, uint8_t *remote16_or_null);
int32_t axon_ble_snapshot(AxonBlePort *p, uint8_t *out, size_t cap);
int32_t axon_ble_send(AxonBlePort *p, const uint8_t *text, size_t len, uint8_t retry_id);
int32_t axon_ble_result(AxonBlePort *p);
typedef struct AxonRoom AxonRoom;
AxonRoom *axon_room_open(const uint8_t *path, size_t len, uint8_t participant);
void axon_room_close(AxonRoom *room);
int32_t axon_room_send(const AxonRoom *room, const uint8_t *text, size_t len);
int32_t axon_room_view(const AxonRoom *room, uint8_t *out, size_t cap);
#endif
