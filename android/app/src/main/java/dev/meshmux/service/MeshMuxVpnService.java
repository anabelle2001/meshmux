package dev.meshmux.service;

import android.app.Notification;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.VpnService;
import android.provider.Settings;
import android.database.ContentObserver;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.util.Log;

import androidx.annotation.NonNull;
import androidx.core.content.ContextCompat;

import java.net.NetworkInterface;
import java.net.SocketException;
import java.util.Arrays;
import java.util.Objects;

import org.json.JSONException;
import org.json.JSONObject;

import dev.meshmux.R;
import dev.meshmux.Repository;
import dev.meshmux.core.CoreSession;
import dev.meshmux.core.NativeCore;
import dev.meshmux.model.DnsServers;
import dev.meshmux.model.Profile;
import dev.meshmux.model.VpnConfig;
import dev.meshmux.ui.MainActivity;

/**
 * The one VPN interface for all profiles. Holds the core while any profile is not Off; rebuilds
 * the interface whenever the core says its shape changed.
 */
public final class MeshMuxVpnService extends VpnService {
    private static final String TAG = "meshmux";
    public static final String ACTION_START = "dev.meshmux.START";
    public static final String ACTION_STOP = "dev.meshmux.STOP";

    private final Handler main = new Handler(Looper.getMainLooper());
    private Repository repo;
    private volatile CoreSession session; // set on the main thread
    private ConnectivityManager cm;
    private ConnectivityManager.NetworkCallback networkCallback;
    private String[] lastDns;
    /** See {@link #setPrivateDns}. */
    private String privateDns;

    public static void start(Context c) {
        ContextCompat.startForegroundService(c, new Intent(c, MeshMuxVpnService.class).setAction(ACTION_START));
    }

    public static void stop(Context c) {
        // startService (not startForegroundService): an already-running service gets the stop;
        // if none runs we create one that immediately stops, without the foreground obligation.
        try {
            c.startService(new Intent(c, MeshMuxVpnService.class).setAction(ACTION_STOP));
        } catch (IllegalStateException e) {
            Log.w(TAG, "stop", e); // app in background and service not running: nothing to stop
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        repo = Repository.get(this);
        cm = getSystemService(ConnectivityManager.class);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent == null ? ACTION_START : intent.getAction();
        // A null intent means the system restarted us (START_STICKY); also covers always-on VPN,
        // which starts the service with action android.net.VpnService.
        if (ACTION_STOP.equals(action)) {
            shutdown();
            stopSelf();
            return START_NOT_STICKY;
        }
        if (!startForegroundCompat()) {
            stopSelf();
            return START_NOT_STICKY;
        }
        if (!repo.anyActive()) {
            // Always-on VPN starts us even when the main switch or every profile is off.
            shutdown();
            stopSelf();
            return START_NOT_STICKY;
        }
        repo.setServiceRunning(true);
        if (session == null && !startCore()) {
            shutdown();
            stopSelf();
            return START_NOT_STICKY;
        }
        return START_STICKY;
    }

    private boolean startForegroundCompat() {
        Notification n = Notifications.service(this);
        try {
            if (Build.VERSION.SDK_INT >= 34) {
                try {
                    startForeground(Notifications.ID_SERVICE, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED);
                } catch (RuntimeException e) {
                    // systemExempted is meant for VPN apps, but fall back if this device disagrees.
                    Log.w(TAG, "systemExempted refused, trying specialUse", e);
                    startForeground(Notifications.ID_SERVICE, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
                }
            } else {
                startForeground(Notifications.ID_SERVICE, n);
            }
            return true;
        } catch (RuntimeException e) {
            Log.e(TAG, "startForeground", e);
            repo.postError("Couldn't start the VPN service: " + e.getMessage());
            return false;
        }
    }

    private boolean startCore() {
        if (!NativeCore.isAvailable()) {
            repo.postError(getString(R.string.native_missing, NativeCore.error()));
            return false;
        }
        //noinspection ResultOfMethodCallIgnored
        repo.stateDir().mkdirs();
        try {
            session = new CoreSession(repo.coreConfigJson(), this::onCoreEventThread);
            if (HostDns.supported()) session.answerDnsInHost();
        } catch (RuntimeException | LinkageError e) {
            Log.e(TAG, "create", e);
            repo.postError("Couldn't start the core: " + e.getMessage());
            return false;
        }
        repo.attachSession(session);
        rebuildTun();
        watchUnderlyingDns();
        return true;
    }

    private void shutdown() {
        if (networkCallback != null) {
            try {
                cm.unregisterNetworkCallback(networkCallback);
            } catch (IllegalArgumentException ignored) {
            }
            networkCallback = null;
        }
        getContentResolver().unregisterContentObserver(privateDnsObserver);
        lastDns = null;
        privateDns = null;
        repo.setPrivateDns(null);
        repo.detachSession();
        if (session != null) {
            CoreSession s = session;
            session = null;
            try {
                s.close();
            } catch (RuntimeException e) {
                Log.e(TAG, "destroy", e);
            }
        }
        repo.setServiceRunning(false);
        stopForeground(STOP_FOREGROUND_REMOVE);
    }

    @Override
    public void onRevoke() {
        // Another VPN took over or the user revoked consent in Settings.
        repo.postError(getString(R.string.vpn_revoked));
        shutdown();
        stopSelf();
    }

    @Override
    public void onDestroy() {
        shutdown();
        super.onDestroy();
    }

    // ---- core events (main thread) ----

    /** Lookups skip the main thread, which may be busy. */
    private void onCoreEventThread(String json) {
        if (!json.startsWith("{\"type\":\"dns_query\"")) {
            main.post(() -> onCoreEvent(json));
            return;
        }
        CoreSession s = session;
        if (s == null || Build.VERSION.SDK_INT < 29) return;
        try {
            JSONObject e = new JSONObject(json);
            long id = e.getLong("id");
            HostDns.resolve(cm, HostDns.fromHex(e.getString("query")), reply -> s.dnsAnswer(id, reply));
        } catch (JSONException ex) {
            Log.w(TAG, "bad query event", ex);
        }
    }

    private void onCoreEvent(String json) {
        if (session == null) return;
        try {
            JSONObject e = new JSONObject(json);
            switch (e.optString("type")) {
                case "vpn_config_changed":
                    rebuildTun();
                    break;
                case "conflicts_changed":
                    repo.refreshStatus();
                    break;
                case "profile":
                    onProfileEvent(e.getString("id"), e.getJSONObject("event"));
                    break;
                default:
                    Log.d(TAG, "unknown event " + json);
            }
        } catch (JSONException ex) {
            Log.w(TAG, "bad event " + json, ex);
        }
    }

    private void onProfileEvent(String id, JSONObject event) {
        String type = event.optString("type");
        if ("login_url".equals(type)) {
            String url = event.optString("url");
            if (url.isEmpty()) { // cancelled or expired
                Notifications.cancelLogin(this, id);
                repo.refreshStatus();
                return;
            }
            String code = event.optString("code", "");
            Profile p = repo.find(id);
            Notifications.showLogin(this, id, p == null ? id : p.displayName(), code);
            if (event.optBoolean("requested")) repo.postLoginPage(id, url, code);
        } else if ("state".equals(type)) {
            String state = event.optString("state");
            if (!"needs_login".equals(state)) {
                Notifications.cancelLogin(this, id);
            }
        }
        repo.refreshStatus();
    }

    // ---- interface ----

    private void rebuildTun() {
        if (session == null) return;
        VpnConfig cfg;
        try {
            String json = session.vpnConfig();
            if (json == null) return;
            cfg = VpnConfig.parse(json);
        } catch (JSONException | RuntimeException e) {
            Log.e(TAG, "vpnConfig", e);
            repo.postError("Bad VPN config from the core: " + e.getMessage());
            return;
        }
        if (cfg.addresses.isEmpty()) {
            // Builder.establish() needs an address; nothing to route yet.
            session.detachTun();
            return;
        }
        Builder b = new Builder().setSession(getString(R.string.app_name)).setMtu(cfg.mtu);
        try {
            for (VpnConfig.Prefix a : cfg.addresses) b.addAddress(a.addr, a.prefixLen);
            for (VpnConfig.Prefix r : cfg.routes) b.addRoute(r.addr, r.prefixLen);
            if (privateDns == null) for (String d : cfg.dnsServers) b.addDnsServer(d);
            // The backends' own sockets must not loop into the tunnel.
            b.addDisallowedApplication(getPackageName());
            // Split tunnel: traffic outside the routes above uses the normal network.
            // Without this, Android blocks a whole address family (e.g. all IPv4)
            // whenever the config has no route for it.
            b.allowFamily(android.system.OsConstants.AF_INET);
            b.allowFamily(android.system.OsConstants.AF_INET6);
        } catch (IllegalArgumentException | PackageManager.NameNotFoundException e) {
            Log.e(TAG, "builder", e);
            repo.postError("Couldn't apply the VPN config: " + e.getMessage());
            return;
        }
        b.setConfigureIntent(PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class),
                PendingIntent.FLAG_IMMUTABLE));
        if (Build.VERSION.SDK_INT >= 29) b.setMetered(false);
        ParcelFileDescriptor pfd;
        try {
            pfd = b.establish();
        } catch (RuntimeException e) {
            Log.e(TAG, "establish", e);
            repo.postError("Couldn't create the VPN interface: " + e.getMessage());
            return;
        }
        if (pfd == null) {
            // Consent was revoked (or never given) in the meantime.
            repo.postError(getString(R.string.vpn_revoked));
            return;
        }
        session.attachTun(pfd.detachFd());
    }

    // ---- upstream DNS ----

    private void watchUnderlyingDns() {
        networkCallback = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onLinkPropertiesChanged(@NonNull Network network, @NonNull LinkProperties lp) {
                NetworkCapabilities caps = cm.getNetworkCapabilities(network);
                if (caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return;
                main.post(() -> applyDns(lp));
            }

            @Override
            public void onLost(@NonNull Network network) {
                main.post(() -> setUpstreamDns(new String[0]));
            }
        };
        // We exclude ourselves from the VPN, so our default network is the underlying one.
        cm.registerDefaultNetworkCallback(networkCallback, main);
        // Changing "Private DNS" doesn't trigger the callback.
        for (String setting : new String[] {"private_dns_mode", "private_dns_specifier"}) {
            getContentResolver().registerContentObserver(Settings.Global.getUriFor(setting), false, privateDnsObserver);
        }
    }

    private final ContentObserver privateDnsObserver = new ContentObserver(main) {
        @Override
        public void onChange(boolean selfChange) {
            main.postDelayed(() -> { // the system needs a moment to apply it
                LinkProperties lp = cm.getLinkProperties(cm.getActiveNetwork());
                if (lp != null) applyDns(lp);
            }, 1000);
        }
    };

    private void applyDns(LinkProperties lp) {
        setUpstreamDns(DnsServers.format(lp.getDnsServers(), interfaceIndex(lp.getInterfaceName())));
        setPrivateDns(Build.VERSION.SDK_INT >= 28 ? lp.getPrivateDnsServerName() : null);
    }

    private static int interfaceIndex(String name) {
        try {
            NetworkInterface i = name == null ? null : NetworkInterface.getByName(name);
            return i == null ? 0 : i.getIndex();
        } catch (SocketException e) {
            return 0;
        }
    }

    /**
     * With "Private DNS" set to a provider, Android sends every lookup there, encrypted, and never
     * asks a VPN's own resolver. It still sends them by way of the VPN's network if that has a
     * resolver, where the provider can't be reached, so every lookup would fail. Offering no
     * resolver leaves lookups as they are without us; only our own names don't resolve.
     */
    private void setPrivateDns(String provider) {
        if (session == null || Objects.equals(provider, privateDns)) return;
        boolean rebuild = (provider == null) != (privateDns == null);
        privateDns = provider;
        repo.setPrivateDns(provider);
        if (rebuild) rebuildTun();
    }

    private void setUpstreamDns(String[] servers) {
        if (session == null || Arrays.equals(servers, lastDns)) return;
        lastDns = servers;
        try {
            session.setUpstreamDns(servers);
        } catch (RuntimeException e) {
            Log.e(TAG, "setUpstreamDns", e);
        }
    }
}
