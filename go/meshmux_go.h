/*
 * C ABI of libmeshmux_go: the vendored Go clients (Tailscale, NetBird), each
 * driven through an in-memory TUN device so that raw IP packets flow to and
 * from the Rust core instead of a kernel interface.
 *
 * Threading: every function may be called from any thread. Callbacks are
 * invoked from Go-owned threads and must not block for long.
 *
 * Memory: buffers passed to callbacks are valid only during the call.
 */
#ifndef MESHMUX_GO_H
#define MESHMUX_GO_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* A packet arrived from the overlay network (destined for this device). */
typedef void (*mmgo_packet_fn)(uint64_t handle, const uint8_t *packet, size_t len);

/*
 * Something changed. `json` is a NUL-terminated UTF-8 object, one of:
 *   {"type":"state","state":"starting"|"needs_login"|"needs_approval"|"connected"|"stopped"|"error","error":"..."}
 *   {"type":"login_url","url":"https://...","code":"ABCD-EFGH","requested":true|false}
 *   {"type":"network","network":{
 *       "self_v4":"100.x.y.z"|null, "self_v6":"fd7a:..."|null,
 *       "domain":"netbird.cloud"|"tail1234.ts.net"|null,
 *       "prefixes":["100.64.0.0/10", ...],
 *       "peers":[{"name":"laptop.netbird.cloud","v4":"100.x.y.z"|null,"v6":"..."|null,
 *                 "online":true|false|null, "relayed":true|false|null}, ...],
 *       "exit_nodes":[{"id":"...","name":"...","peers":["gw.netbird.cloud", ...]}, ...],
 *       "exit_node":"..."|null,
 *       "account":{"name":"alice@example.com","sso":true|false}|null}}
 * "needs_approval": logged in, but an admin has to let the device in first.
 * "online" is null when the client can't tell. "relayed" says whether traffic
 * takes a detour through a relay server; null when not connected to the device. An exit node's "id" is what
 * mmgo_set_exit_node takes; "peers" are the devices behind it. "exit_node" is
 * the one in effect: until it is the one asked for, internet packets given to
 * mmgo_send may leave through another or be dropped.
 * In "login_url", "code" is what the page asks the user to compare (left out if
 * the network doesn't use codes), and "requested" tells whether this answers
 * mmgo_login. An empty "url" means the last page is used up or expired; a new
 * one comes only after mmgo_login.
 * "network" is sent whenever any of those fields change, and again after a
 * restart. "error" can be final (the client gave up) or be followed by other
 * states; mmgo_stop then mmgo_start retries either way.
 * After mmgo_stop or mmgo_free returns, no events arrive for the handle until
 * it is started again.
 */
typedef void (*mmgo_event_fn)(uint64_t handle, const char *json);

/* Must be called once before anything else. Calling it again replaces the callbacks. */
void mmgo_init(mmgo_packet_fn on_packet, mmgo_event_fn on_event);

/*
 * Creates a client. Returns a handle > 0, or 0 on error (see mmgo_last_error).
 * config_json fields:
 *   "kind":            "netbird" | "tailscale"            (required)
 *   "state_dir":       directory for keys/state, private to this profile (required)
 *   "hostname":        device name shown in the network's admin panel
 *   "mtu":             default 1280
 *   NetBird:   "management_url" (default https://api.netbird.io:443), "setup_key"
 *   Tailscale: "control_url" (default Tailscale's), "auth_key"
 * Without a setup/auth key the client logs in interactively: it emits
 * "needs_login" and a "login_url" event for the host to open in a browser.
 */
uint64_t mmgo_new(const char *config_json);

/* Connects in the background; progress arrives as events. 0 on success.
 * Starting a client that is already running does nothing. */
int mmgo_start(uint64_t handle);

/* Disconnects and waits until the client has shut down; emits "stopped" if
 * it was running. Safe to call twice. 0 on success. */
int mmgo_stop(uint64_t handle);

/* Stops if needed and releases the handle. */
void mmgo_free(uint64_t handle);

/* Sends a packet from this device into the overlay network. Never blocks for long; drops when congested. */
void mmgo_send(uint64_t handle, const uint8_t *packet, size_t len);

/* Call when the user wants to log in now. A "login_url" event with
 * "requested":true follows, with a page that is still good: login codes work
 * only once, so a page that was opened before and abandoned is replaced.
 * Starts the client if it isn't running. */
int mmgo_login(uint64_t handle);

/* Chooses the exit node by "id" from the "network" event; NULL or "" for none.
 * May be called at any time, also before mmgo_start or before the exit node
 * is known: it is applied as soon as possible and kept across restarts of the
 * client. Once applied, packets to internet addresses given to mmgo_send
 * leave through that node. */
int mmgo_set_exit_node(uint64_t handle, const char *id);

/* Logs out (forgets the account) and stops. Deregisters from the
 * control/management server; the local identity in state_dir is deleted even if
 * that fails, but then the result is -1 and mmgo_last_error tells why. */
int mmgo_logout(uint64_t handle);

/* Error text of the most recent failed call (process-wide), or NULL. Free with mmgo_free_string. */
char *mmgo_last_error(void);
void mmgo_free_string(char *s);

#ifdef __cplusplus
}
#endif

#endif
