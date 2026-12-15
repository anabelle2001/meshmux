package dev.meshmux.ui;

import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.widget.Toast;

import androidx.browser.customtabs.CustomTabsClient;
import androidx.browser.customtabs.CustomTabsIntent;

import java.util.Collections;

import dev.meshmux.R;

/**
 * Opens login pages. Each login gets its own throwaway browser session where the browser supports
 * it; otherwise a second profile would silently sign in to the account the first one used.
 */
final class Browser {
    private Browser() {}

    /** @param code what the page asks to compare, or empty */
    static void openLogin(Context c, String url, String code) {
        boolean separate = supportsSeparateSession(c);
        try {
            c.startActivity(loginIntent(c, url));
            String hint = code.isEmpty() ? "" : c.getString(R.string.login_code, code);
            if (!separate) hint += (hint.isEmpty() ? "" : "\n") + c.getString(R.string.login_shared_session);
            if (!hint.isEmpty()) Toast.makeText(c, hint, Toast.LENGTH_LONG).show();
        } catch (ActivityNotFoundException e) {
            Toast.makeText(c, url, Toast.LENGTH_LONG).show();
        }
    }

    /** Browsers without Custom Tabs ignore the extras and open a normal tab. */
    private static Intent loginIntent(Context c, String url) {
        CustomTabsIntent tab = new CustomTabsIntent.Builder()
                .setEphemeralBrowsingEnabled(supportsSeparateSession(c))
                .build();
        return tab.intent.setData(Uri.parse(url));
    }

    private static boolean supportsSeparateSession(Context c) {
        String browser = CustomTabsClient.getPackageName(c, Collections.emptyList());
        return browser != null && CustomTabsClient.isEphemeralBrowsingSupported(c, browser);
    }
}
