package dev.meshmux.core;

/**
 * Owns one MeshMux handle. All calls are serialized and become no-ops after {@link #close}, so a
 * status poll racing with service shutdown can't touch a freed handle.
 */
public final class CoreSession {
    private long handle;

    /** @throws IllegalArgumentException if the config is invalid (from MeshMux.create) */
    public CoreSession(String configJson, MeshMux.Listener listener) {
        handle = MeshMux.create(configJson, listener);
    }

    public synchronized boolean isOpen() {
        return handle != 0;
    }

    public synchronized void setProfiles(String json) {
        if (handle != 0) MeshMux.setProfiles(handle, json);
    }

    public synchronized void setExitNode(String json) {
        if (handle != 0) MeshMux.setExitNode(handle, json);
    }

    public synchronized void setExitPolicy(String json) {
        if (handle != 0) MeshMux.setExitPolicy(handle, json);
    }

    public synchronized String vpnConfig() {
        return handle != 0 ? MeshMux.vpnConfig(handle) : null;
    }

    /** Takes ownership of fd; closes it if the session is already closed. */
    public synchronized void attachTun(int fd) {
        if (handle != 0) {
            MeshMux.attachTun(handle, fd);
        } else {
            try {
                android.os.ParcelFileDescriptor.adoptFd(fd).close();
            } catch (java.io.IOException ignored) {
            }
        }
    }

    public synchronized void detachTun() {
        if (handle != 0) MeshMux.detachTun(handle);
    }

    public synchronized void setUpstreamDns(String[] servers) {
        if (handle != 0) MeshMux.setUpstreamDns(handle, servers);
    }

    public synchronized void login(String profileId) {
        if (handle != 0) MeshMux.login(handle, profileId);
    }

    /** False if the session is closed and nothing was done. */
    public synchronized boolean forget(String profileId) {
        if (handle == 0) return false;
        MeshMux.forget(handle, profileId);
        return true;
    }

    /** False if the session is closed and nothing was done. */
    public synchronized boolean signOut(String profileId) {
        if (handle == 0) return false;
        MeshMux.signOut(handle, profileId);
        return true;
    }

    public synchronized void answerDnsInHost() {
        if (handle != 0) MeshMux.answerDnsInHost(handle);
    }

    public synchronized void dnsAnswer(long id, byte[] reply) {
        if (handle != 0) MeshMux.dnsAnswer(handle, id, reply);
    }

    public synchronized void measureLatency(String profileId) {
        if (handle != 0) MeshMux.measureLatency(handle, profileId);
    }

    public synchronized String diagnostics() {
        return handle != 0 ? MeshMux.diagnostics(handle) : null;
    }

    public synchronized String status() {
        return handle != 0 ? MeshMux.status(handle) : null;
    }

    public synchronized void close() {
        if (handle != 0) {
            long h = handle;
            handle = 0;
            MeshMux.destroy(h);
        }
    }
}
