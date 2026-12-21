package dev.meshmux.ui;

import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.net.Uri;
import android.widget.Toast;

import androidx.browser.customtabs.CustomTabsClient;
import androidx.browser.customtabs.CustomTabsIntent;

import java.util.Collections;

import dev.meshmux.R;

/**
 * Opens login pages. By default each login gets its own throwaway browser session where the browser
 * supports it; otherwise a second profile would silently sign in to the account the first one used.
 * Settings can send logins to the normal browser app instead, with its saved accounts.
 */
final class Browser {
    private Browser() {}

    private static SharedPreferences prefs(Context c) {
        return c.getSharedPreferences("login", Context.MODE_PRIVATE);
    }

    static boolean loginInBrowserApp(Context c) {
        return prefs(c).getBoolean("browser_app", false);
    }

    static void setLoginInBrowserApp(Context c, boolean on) {
        prefs(c).edit().putBoolean("browser_app", on).apply();
    }

    /** @param code what the page asks to compare, or empty */
    static void openLogin(Context c, String url, String code) {
        boolean app = loginInBrowserApp(c);
        boolean separate = !app && supportsSeparateSession(c);
        try {
            c.startActivity(app ? browserAppIntent(url) : tabIntent(url, separate));
            String hint = code.isEmpty() ? "" : c.getString(R.string.login_code, code);
            if (!separate) hint += (hint.isEmpty() ? "" : "\n") + c.getString(R.string.login_shared_session);
            if (!hint.isEmpty()) Toast.makeText(c, hint, Toast.LENGTH_LONG).show();
        } catch (ActivityNotFoundException e) {
            Toast.makeText(c, url, Toast.LENGTH_LONG).show();
        }
    }

    /** Browsers without Custom Tabs ignore the extras and open a normal tab. */
    private static Intent tabIntent(String url, boolean separate) {
        CustomTabsIntent tab = new CustomTabsIntent.Builder()
                .setEphemeralBrowsingEnabled(separate)
                .build();
        return tab.intent.setData(Uri.parse(url));
    }

    private static Intent browserAppIntent(String url) {
        return new Intent(Intent.ACTION_VIEW, Uri.parse(url))
                .addCategory(Intent.CATEGORY_BROWSABLE)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
    }

    private static boolean supportsSeparateSession(Context c) {
        String browser = CustomTabsClient.getPackageName(c, Collections.emptyList());
        return browser != null && CustomTabsClient.isEphemeralBrowsingSupported(c, browser);
    }
}
