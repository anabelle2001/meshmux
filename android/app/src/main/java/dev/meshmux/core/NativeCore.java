package dev.meshmux.core;

/**
 * Checks once whether libmeshmux_jni.so (and its dependency libmeshmux_go.so) can be loaded,
 * so the UI can show an error instead of crashing when the libraries are missing.
 */
public final class NativeCore {
    private static volatile Boolean available;
    private static volatile String error;

    private NativeCore() {}

    public static synchronized boolean isAvailable() {
        if (available == null) {
            try {
                // Runs MeshMux's static initializer, i.e. System.loadLibrary.
                Class.forName(MeshMux.class.getName(), true, NativeCore.class.getClassLoader());
                available = true;
            } catch (LinkageError | ClassNotFoundException e) {
                // UnsatisfiedLinkError on the first try; NoClassDefFoundError if anything retried it.
                error = e.getClass().getSimpleName() + ": " + e.getMessage();
                available = false;
            }
        }
        return available;
    }

    /** Why loading failed, or null. */
    public static String error() {
        isAvailable();
        return error;
    }
}
