package dev.meshmux;

import android.app.Application;

import dev.meshmux.service.Notifications;
import dev.meshmux.ui.Look;

public final class MeshMuxApp extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        Notifications.createChannels(this);
        Look.applyNight(this);
    }
}
