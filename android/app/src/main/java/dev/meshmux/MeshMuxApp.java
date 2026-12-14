package dev.meshmux;

import android.app.Application;

import dev.meshmux.service.Notifications;

public final class MeshMuxApp extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        Notifications.createChannels(this);
    }
}
