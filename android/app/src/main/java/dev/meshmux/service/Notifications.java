package dev.meshmux.service;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;

import androidx.core.app.NotificationCompat;
import androidx.core.app.NotificationManagerCompat;

import dev.meshmux.R;
import dev.meshmux.ui.MainActivity;

public final class Notifications {
    public static final String CHANNEL_SERVICE = "service";
    public static final String CHANNEL_LOGIN = "login";
    public static final int ID_SERVICE = 1;

    private Notifications() {}

    public static void createChannels(Context c) {
        NotificationManager nm = c.getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel(CHANNEL_SERVICE,
                c.getString(R.string.channel_service), NotificationManager.IMPORTANCE_LOW));
        nm.createNotificationChannel(new NotificationChannel(CHANNEL_LOGIN,
                c.getString(R.string.channel_login), NotificationManager.IMPORTANCE_HIGH));
    }

    static PendingIntent openApp(Context c) {
        Intent i = new Intent(c, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        return PendingIntent.getActivity(c, 0, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    static Notification service(Context c) {
        return new NotificationCompat.Builder(c, CHANNEL_SERVICE)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle(c.getString(R.string.app_name))
                .setContentText(c.getString(R.string.notification_running))
                .setContentIntent(openApp(c))
                .setOngoing(true)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .build();
    }

    private static int loginId(String profileId) {
        return 1000 + (profileId.hashCode() & 0xffff);
    }

    /**
     * Asks for a login. While the login page is open it doubles as the place to compare the code.
     * Needs POST_NOTIFICATIONS on API 33+; silently does nothing without it.
     */
    @SuppressWarnings("MissingPermission")
    static void showLogin(Context c, String profileId, String profileName, String code) {
        // Through the app rather than straight to the page: the app makes sure the code is unused.
        Intent open = new Intent(c, MainActivity.class).putExtra(MainActivity.EXTRA_LOGIN, profileId)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent pi = PendingIntent.getActivity(c, loginId(profileId), open,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        Notification n = new NotificationCompat.Builder(c, CHANNEL_LOGIN)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle(c.getString(R.string.notification_login_title, profileName))
                .setContentText(code.isEmpty() ? c.getString(R.string.notification_login_text)
                        : c.getString(R.string.notification_login_code, code))
                .setContentIntent(pi)
                .setAutoCancel(true)
                .setPriority(NotificationCompat.PRIORITY_HIGH)
                .build();
        try {
            NotificationManagerCompat.from(c).notify(loginId(profileId), n);
        } catch (SecurityException ignored) {
            // No notification permission; the in-app button still works.
        }
    }

    static void cancelLogin(Context c, String profileId) {
        NotificationManagerCompat.from(c).cancel(loginId(profileId));
    }
}
