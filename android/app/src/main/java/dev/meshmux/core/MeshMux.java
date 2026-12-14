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
     *     "slot":1..65535,"backend":{...mmgo_new config without kind/state_dir...}}]
     * @throws IllegalArgumentException if the list is invalid (duplicate label, bad slot, ...)
     */
    public static native void setProfiles(long handle, String profilesJson);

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

    /** Forgets the account of one profile and stops its backend. */
    public static native void logout(long handle, String profileId);

    /**
     * Snapshot for the UI: {"profiles":[{"id","state","address","login_url","error","peers":N}],
     * "conflicts":[{"winner","loser","reason":{"kind":"prefix"|"peer_address"|"source_address",...}}]}
     */
    public static native String status(long handle);

    /** Stops everything and frees the instance. The handle must not be used afterwards. */
    public static native void destroy(long handle);
}
