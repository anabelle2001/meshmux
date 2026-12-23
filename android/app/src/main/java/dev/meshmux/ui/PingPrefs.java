package dev.meshmux.ui;

import android.content.Context;
import android.content.SharedPreferences;

/** Latency ping interval setting (milliseconds; 0 means off). */
final class PingPrefs {
    private static final String PREFS = "meshmux_settings";
    private static final String KEY_PING_MS = "ping_interval_ms";

    static final long OFF = 0L;
    static final long DEFAULT_MS = 15_000L;

    private PingPrefs() {}

    static long intervalMs(Context c) {
        return prefs(c).getLong(KEY_PING_MS, DEFAULT_MS);
    }

    static void setIntervalMs(Context c, long ms) {
        prefs(c).edit().putLong(KEY_PING_MS, Math.max(0L, ms)).apply();
    }

    private static SharedPreferences prefs(Context c) {
        return c.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }
}
