package dev.meshmux.service;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Build;
import android.provider.Settings;

import java.net.InetAddress;
import java.util.List;

/**
 * Which DNS servers answer the names meshmux doesn't know, and who chose them. This is the network
 * below the VPN: meshmux is excluded from its own.
 */
public final class NetworkDns {
    public enum Source { WIFI, MOBILE, ETHERNET, OTHER_VPN, OTHER }

    /** Android's "Private DNS" setting. */
    public enum PrivateDns { OFF, AUTOMATIC, PROVIDER }

    public final Network network;
    public final Source source;
    /** In the order Android tries them. */
    public final List<InetAddress> servers;
    public final PrivateDns privateDns;
    /** The server name entered in Android's settings, or null. */
    public final String provider;
    /** Lookups are encrypted on their way to the server. */
    public final boolean encrypted;

    private NetworkDns(Network network, Source source, LinkProperties lp, PrivateDns privateDns) {
        this.network = network;
        this.source = source;
        servers = lp.getDnsServers();
        provider = Build.VERSION.SDK_INT >= 28 ? lp.getPrivateDnsServerName() : null;
        encrypted = Build.VERSION.SDK_INT >= 28 && lp.isPrivateDnsActive();
        this.privateDns = provider != null ? PrivateDns.PROVIDER : privateDns;
    }

    /** Null without a network. */
    public static NetworkDns current(Context c) {
        ConnectivityManager cm = c.getSystemService(ConnectivityManager.class);
        Network n = cm.getActiveNetwork();
        LinkProperties lp = n == null ? null : cm.getLinkProperties(n);
        NetworkCapabilities caps = n == null ? null : cm.getNetworkCapabilities(n);
        if (lp == null || caps == null) return null;
        Source source = caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) ? Source.OTHER_VPN
                : caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ? Source.WIFI
                : caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) ? Source.MOBILE
                : caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) ? Source.ETHERNET : Source.OTHER;
        String mode = Settings.Global.getString(c.getContentResolver(), "private_dns_mode");
        return new NetworkDns(n, source, lp, "off".equals(mode) || Build.VERSION.SDK_INT < 28
                ? PrivateDns.OFF : PrivateDns.AUTOMATIC); // automatic is the default
    }
}
