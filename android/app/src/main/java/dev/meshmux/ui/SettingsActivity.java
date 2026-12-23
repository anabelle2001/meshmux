package dev.meshmux.ui;

import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.os.Bundle;
import android.view.View;
import android.widget.ImageView;
import android.widget.TextView;

import androidx.appcompat.app.AppCompatDelegate;

import com.google.android.material.appbar.MaterialToolbar;
import com.google.android.material.button.MaterialButtonToggleGroup;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.materialswitch.MaterialSwitch;
import com.google.android.material.slider.Slider;

import dev.meshmux.BuildInfo;
import dev.meshmux.R;

/** How the app looks, where login pages open, and where to find out what it's doing. */
public final class SettingsActivity extends BaseActivity {
    private static final int[] COLORS = {
            0xFF1B6EF3, 0xFF6750A4, 0xFFB3396F, 0xFFC0392B, 0xFFD2691E, 0xFF8A7000, 0xFF2E7D32, 0xFF5F6368,
    };
    private static final int[] COLOR_NAMES = {
            R.string.color_blue, R.string.color_purple, R.string.color_pink, R.string.color_red,
            R.string.color_orange, R.string.color_yellow, R.string.color_green, R.string.color_gray,
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_settings);
        this.<MaterialToolbar>findViewById(R.id.toolbar).setNavigationOnClickListener(v -> finish());

        MaterialButtonToggleGroup theme = findViewById(R.id.theme);
        int night = Look.night(this);
        theme.check(night == AppCompatDelegate.MODE_NIGHT_NO ? R.id.theme_light
                : night == AppCompatDelegate.MODE_NIGHT_YES ? R.id.theme_dark : R.id.theme_system);
        theme.addOnButtonCheckedListener((g, id, checked) -> {
            if (!checked) return;
            Look.setNight(this, id == R.id.theme_light ? AppCompatDelegate.MODE_NIGHT_NO
                    : id == R.id.theme_dark ? AppCompatDelegate.MODE_NIGHT_YES
                    : AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM);
        });

        boolean colors = Look.canChangeColors();
        findViewById(R.id.colors_unavailable).setVisibility(colors ? View.GONE : View.VISIBLE);
        if (colors) showColors();

        MaterialSwitch browserApp = findViewById(R.id.login_browser_app);
        browserApp.setChecked(Browser.loginInBrowserApp(this));
        browserApp.setOnCheckedChangeListener((v, on) -> Browser.setLoginInBrowserApp(this, on));

        MaterialButtonToggleGroup pingFreq = findViewById(R.id.ping_frequency);
        long pingMs = PingPrefs.intervalMs(this);
        pingFreq.check(pingMs <= 0 ? R.id.ping_off
                : pingMs <= 5_000 ? R.id.ping_5s
                : pingMs <= 15_000 ? R.id.ping_15s
                : pingMs <= 30_000 ? R.id.ping_30s
                : R.id.ping_60s);
        pingFreq.addOnButtonCheckedListener((g, id, checked) -> {
            if (!checked) return;
            long ms = id == R.id.ping_off ? PingPrefs.OFF
                    : id == R.id.ping_5s ? 5_000L
                    : id == R.id.ping_15s ? 15_000L
                    : id == R.id.ping_30s ? 30_000L
                    : 60_000L;
            PingPrefs.setIntervalMs(this, ms);
        });

        findViewById(R.id.logs).setOnClickListener(v -> startActivity(new Intent(this, LogsActivity.class)));
        findViewById(R.id.connection_check).setOnClickListener(
                v -> startActivity(new Intent(this, ConnectionCheckActivity.class)));
        this.<TextView>findViewById(R.id.version).setText(getString(R.string.version, BuildInfo.version(this)));
    }

    private void showColors() {
        int chosen = Look.color(this);
        swatch(Look.COLOR_DEFAULT, getColor(R.color.default_swatch), getString(R.string.color_default), chosen == Look.COLOR_DEFAULT);
        swatch(Look.COLOR_WALLPAPER, getColor(android.R.color.system_accent1_600), getString(R.string.color_wallpaper),
                chosen == Look.COLOR_WALLPAPER);
        boolean listed = !Look.isCustom(chosen);
        for (int i = 0; i < COLORS.length; i++) {
            listed |= chosen == COLORS[i];
            swatch(COLORS[i], COLORS[i], getString(COLOR_NAMES[i]), chosen == COLORS[i]);
        }
        View custom = addSwatch(listed ? null : chosen, getString(R.string.color_custom), !listed);
        custom.setOnClickListener(v -> pickCustom(listedHue(chosen)));
    }

    private void swatch(int value, int shown, String name, boolean selected) {
        addSwatch(shown, name, selected).setOnClickListener(v -> choose(value));
    }

    /** @param color null for "pick one" */
    private View addSwatch(Integer color, String name, boolean selected) {
        android.view.ViewGroup colors = findViewById(R.id.colors);
        View v = getLayoutInflater().inflate(R.layout.item_color, colors, false);
        ImageView circle = v.findViewById(R.id.circle);
        if (color != null) circle.setBackgroundTintList(ColorStateList.valueOf(color));
        else circle.setBackgroundResource(R.drawable.bg_hues);
        circle.setImageResource(selected ? R.drawable.ic_check : 0);
        this.<TextView>in(v, R.id.color_name).setText(name);
        v.setSelected(selected);
        colors.addView(v);
        return v;
    }

    private <T extends View> T in(View parent, int id) {
        return parent.findViewById(id);
    }

    private void choose(int color) {
        if (color == Look.color(this)) return;
        Look.setColor(this, color);
        recreate();
    }

    private static float listedHue(int color) {
        float[] hsv = new float[3];
        Color.colorToHSV(Look.isCustom(color) ? color : 0xFF2E6B5E, hsv);
        return hsv[0];
    }

    private static int colorOf(float hue) {
        return Color.HSVToColor(new float[] {hue, 0.75f, 0.75f});
    }

    private void pickCustom(float start) {
        View v = getLayoutInflater().inflate(R.layout.dialog_hue, null);
        View preview = v.findViewById(R.id.preview);
        Slider hue = v.findViewById(R.id.hue);
        hue.setValue(Math.min(359, Math.round(start)));
        preview.setBackgroundTintList(ColorStateList.valueOf(colorOf(hue.getValue())));
        hue.addOnChangeListener((s, value, user) ->
                preview.setBackgroundTintList(ColorStateList.valueOf(colorOf(value))));
        new MaterialAlertDialogBuilder(this)
                .setTitle(R.string.color_custom_title)
                .setView(v)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.use_color, (d, w) -> choose(colorOf(hue.getValue())))
                .show();
    }
}
