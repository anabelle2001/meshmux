package dev.meshmux.ui;

import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.os.Build;

import androidx.appcompat.app.AppCompatDelegate;

import com.google.android.material.color.DynamicColors;
import com.google.android.material.color.DynamicColorsOptions;

/** Light or dark, and which colours. */
public final class Look {
    /** Colour choices besides these are the ARGB value the palette is made from. */
    static final int COLOR_DEFAULT = 0;
    static final int COLOR_WALLPAPER = 1;

    private Look() {}

    private static SharedPreferences prefs(Context c) {
        return c.getSharedPreferences("look", Context.MODE_PRIVATE);
    }

    /** One of AppCompatDelegate.MODE_NIGHT_{FOLLOW_SYSTEM,NO,YES}. */
    static int night(Context c) {
        return prefs(c).getInt("night", AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM);
    }

    static void setNight(Context c, int mode) {
        prefs(c).edit().putInt("night", mode).apply();
        AppCompatDelegate.setDefaultNightMode(mode);
    }

    public static void applyNight(Context c) {
        AppCompatDelegate.setDefaultNightMode(night(c));
    }

    /** Android makes the palettes, from version 12 on. */
    static boolean canChangeColors() {
        return Build.VERSION.SDK_INT >= 31 && DynamicColors.isDynamicColorAvailable();
    }

    static int color(Context c) {
        return canChangeColors() ? prefs(c).getInt("color", COLOR_DEFAULT) : COLOR_DEFAULT;
    }

    static void setColor(Context c, int color) {
        prefs(c).edit().putInt("color", color).apply();
    }

    static boolean isCustom(int color) {
        return Color.alpha(color) == 0xff;
    }

    /** Call before the activity's onCreate. */
    static void applyColor(BaseActivity a, int color) {
        if (color == COLOR_WALLPAPER) {
            DynamicColors.applyToActivityIfAvailable(a);
        } else if (isCustom(color)) {
            DynamicColors.applyToActivityIfAvailable(a,
                    new DynamicColorsOptions.Builder().setContentBasedSource(color).build());
        }
    }
}
