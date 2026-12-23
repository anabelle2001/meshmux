package dev.meshmux.service;

import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.net.VpnService;
import android.os.Build;
import android.provider.Settings;

/**
 * Android's own switches for a VPN app. "Block connections without VPN" drops everything that
 * doesn't go through the tunnel. meshmux only carries its networks' traffic, so with that switch on
 * the rest of the internet is unreachable unless an exit node is in use, and so are login pages. Some
 * systems turn it on by default.
 */
public final class SystemVpn {
    private SystemVpn() {}

    /** Whether "Block connections without VPN" is on for this app. Always false before Android 10. */
    public static boolean blocksOtherTraffic() {
        if (Build.VERSION.SDK_INT < 29) return false;
        try {
            // Asks the system about the calling app; works whether or not the service runs.
            return new VpnService().isLockdownEnabled();
        } catch (RuntimeException e) {
            return false;
        }
    }

    /** Whether Android's "Always-on VPN" switch is enabled for this app. Always false before Android 10. */
    public static boolean isAlwaysOn() {
        if (Build.VERSION.SDK_INT < 29) return false;
        try {
            return new VpnService().isAlwaysOn();
        } catch (RuntimeException e) {
            return false;
        }
    }

    /** Opens the list of VPN apps, where the gear next to meshmux leads to the switches. */
    public static void openSettings(Context c) {
        try {
            c.startActivity(new Intent(Settings.ACTION_VPN_SETTINGS));
        } catch (ActivityNotFoundException e) {
            c.startActivity(new Intent(Settings.ACTION_SETTINGS));
        }
    }
}
