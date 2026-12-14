package dev.meshmux.ui;

import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.widget.Toast;

import androidx.browser.customtabs.CustomTabsIntent;

final class Browser {
    private Browser() {}

    /** Opens a URL in a Custom Tab, falling back to any browser. */
    static void open(Context c, String url) {
        Uri uri = Uri.parse(url);
        try {
            new CustomTabsIntent.Builder().build().launchUrl(c, uri);
        } catch (ActivityNotFoundException e) {
            try {
                c.startActivity(new Intent(Intent.ACTION_VIEW, uri));
            } catch (ActivityNotFoundException e2) {
                Toast.makeText(c, url, Toast.LENGTH_LONG).show();
            }
        }
    }
}
