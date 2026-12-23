package dev.meshmux.core;

/**
 * JNI binding to the Rust core (libmeshmux_jni.so).
 *
 * <p>All JSON shapes are documented in docs/jni.md. Methods may be called from any thread.
 * Listener callbacks arrive on native threads; hop to the main thread before touching UI.
 */
public final class MeshMux {
    static {
        System.loadLibrary("meshmux_jni");
    }

    private MeshMux() {}

    /** Receives events from the core, as JSON objects (see docs/jni.md). */
    public interface Listener {
        void onEvent(String json);
    }

    /**
     * Creates a core instance.
     *
     * @param configJson {"ula_prefix":"fdxx:xxxx:xxxx::","mtu":1280,"state_dir":"/data/..."}
     * @return a handle for the other methods
     * @throws IllegalArgumentException if the config is invalid
     */
    public static native long create(String configJson, Listener listener);

    /**
     * Replaces the profile list. Starts backends for profiles that are no longer Off, stops
     * backends for profiles that are now Off or removed, and restarts a backend whose
     * {@code backend} object changed.
     *
     * @param profilesJson [{"id","kind":"netbird"|"tailscale","label","mode":"off"|"qualified"|"on",
     *     "slot":1..65535,"backend":{...mmgo_new config without kind/state_dir...},
     *     "overrides":{"<device id>":"qualified"|"ignore"}}]
     * @throws IllegalArgumentException if the list is invalid (duplicate label, bad slot, ...)
     */
    public static native void setProfiles(long handle, String profilesJson);

    /**
     * Sends internet traffic through an exit node, or directly.
     *
     * @param json {"profile":"<profile id>","node":"<exit node id>"}, or null for none
     */
    public static native void setExitNode(long handle, String json);

    /**
     * Applies an ordered exit-node policy: {"mode":"disabled"|"on"|"always_on",
     * "nodes":[{"profile":"<id>","node":"<node id>"}]}.
     */
    public static native void setExitPolicy(long handle, String json);

    /**
     * How the VPN interface should look now: {"mtu":1280,"addresses":[{"addr":"...","prefix_len":64}],
     * "routes":["fd..::/48",...],"dns_servers":["fd..::53"]}. Rebuild the interface whenever a
     * {"type":"vpn_config_changed"} event arrives.
     */
    public static native String vpnConfig(long handle);

    /** Hands over a TUN file descriptor (from ParcelFileDescriptor.detachFd()). The core closes it. */
    public static native void attachTun(long handle, int fd);

    /** Stops using and closes the current TUN descriptor. */
    public static native void detachTun(long handle);

    /** Resolvers for names the core doesn't answer itself, e.g. {"192.168.1.1", "[2001:db8::1]:53"}. */
    public static native void setUpstreamDns(long handle, String[] servers);

    /**
     * The user wants to log in now. A login_url event with "requested": true follows, whose page is
     * still good; open that one, since a login code works only once.
     */
    public static native void login(long handle, String profileId);

    /**
     * Logs a profile out and deletes its state directory, in the background. Call before removing
     * it with {@link #setProfiles}.
     */
    public static native void forget(long handle, String profileId);

    /** Logs a profile out, in the background, but keeps it: it needs a login (or its key) again. */
    public static native void signOut(long handle, String profileId);

    /**
     * Snapshot for the UI; see docs/jni.md.
     */
    public static native String status(long handle);

    /**
     * Makes the core hand DNS queries it can't answer to the host instead of sending them itself, as
     * {"type":"dns_query","id":N,"query":"hex"} events. Each needs a {@link #dnsAnswer}.
     */
    public static native void answerDnsInHost(long handle);

    /** @param reply the DNS message, or null if it couldn't be resolved */
    public static native void dnsAnswer(long handle, long id, byte[] reply);

    /**
     * Measures round trips to a profile's devices. The results show up as "latency_ms" in
     * {@link #status} and go away after 20 seconds, so call it every few seconds while someone is
     * looking.
     */
    public static native void measureLatency(long handle, String profileId);

    /** Counters since the start: {"tun_packets","dns_forwarded","dns_answered","dns_failed",...}. */
    public static native String diagnostics(long handle);

    /** Stops everything and frees the instance. The handle must not be used afterwards. */
    public static native void destroy(long handle);
}
