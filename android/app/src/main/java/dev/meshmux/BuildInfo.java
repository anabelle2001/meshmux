package dev.meshmux;

import android.content.Context;
import android.content.pm.PackageManager;

public final class BuildInfo {
    private BuildInfo() {}

    public static String version(Context c) {
        try {
            return c.getPackageManager().getPackageInfo(c.getPackageName(), 0).versionName;
        } catch (PackageManager.NameNotFoundException e) {
            return "?";
        }
    }
}
