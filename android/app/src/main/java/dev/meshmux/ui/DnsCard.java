package dev.meshmux.ui;

import android.app.Activity;
import android.content.Intent;
import android.net.Network;
import android.provider.Settings;
import android.view.View;
import android.widget.TextView;

import com.google.android.material.dialog.MaterialAlertDialogBuilder;

import java.net.InetAddress;
import java.net.UnknownHostException;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import dev.meshmux.R;
import dev.meshmux.service.NetworkDns;

/** Says where lookups go that meshmux doesn't answer, and why there. */
final class DnsCard {
    private final Activity activity;
    private final TextView server, reason;
    private final ExecutorService worker = Executors.newSingleThreadExecutor();

    /** Host names of the servers on {@link #namesFrom}; "" while looking or if it has none. */
    private final Map<InetAddress, String> names = new HashMap<>();
    private Network namesFrom;

    DnsCard(Activity activity, View row) {
        this.activity = activity;
        server = row.findViewById(R.id.dns_server);
        reason = row.findViewById(R.id.dns_reason);
        row.setOnClickListener(v -> showDetails());
    }

    void close() {
        worker.shutdownNow();
    }

    void update() {
        NetworkDns dns = NetworkDns.current(activity);
        if (dns == null || (dns.servers.isEmpty() && dns.provider == null)) {
            server.setText(R.string.dns_none);
            reason.setText(R.string.dns_none_why);
            return;
        }
        if (dns.provider != null) {
            server.setText(dns.provider);
            reason.setText(R.string.dns_provider);
            return;
        }
        InetAddress first = dns.servers.get(0);
        String name = nameOf(dns, first);
        server.setText(name.isEmpty() ? first.getHostAddress() : name);
        reason.setText(activity.getString(dns.encrypted ? R.string.dns_from_encrypted : R.string.dns_from, source(dns)));
    }

    /** "" until it's known; {@link #update} runs again then. */
    private String nameOf(NetworkDns dns, InetAddress a) {
        if (!dns.network.equals(namesFrom)) {
            names.clear(); // the same address is a different router elsewhere
            namesFrom = dns.network;
        }
        String known = names.putIfAbsent(a, "");
        if (known != null) return known;
        Network on = dns.network;
        worker.execute(() -> {
            String name;
            try {
                // A fresh object, whose name isn't cached yet.
                name = InetAddress.getByAddress(a.getAddress()).getCanonicalHostName();
            } catch (UnknownHostException | RuntimeException e) {
                return;
            }
            // Without a name this gives the address back. Either way an IPv6 address has a colon.
            if (name.equals(a.getHostAddress()) || name.contains(":")) return;
            activity.runOnUiThread(() -> {
                if (!on.equals(namesFrom) || activity.isDestroyed()) return;
                names.put(a, name);
                update();
            });
        });
        return "";
    }

    private String source(NetworkDns dns) {
        switch (dns.source) {
            case WIFI: return activity.getString(R.string.dns_source_wifi);
            case MOBILE: return activity.getString(R.string.dns_source_mobile);
            case ETHERNET: return activity.getString(R.string.dns_source_ethernet);
            case OTHER_VPN: return activity.getString(R.string.dns_source_vpn);
            default: return activity.getString(R.string.dns_source_other);
        }
    }

    private void showDetails() {
        NetworkDns dns = NetworkDns.current(activity);
        StringBuilder text = new StringBuilder();
        if (dns == null) {
            text.append(activity.getString(R.string.dns_details_none));
        } else if (dns.provider != null) {
            text.append(activity.getString(R.string.dns_details_provider, dns.provider));
        } else {
            text.append(activity.getString(R.string.dns_details_intro)).append("\n");
            for (InetAddress a : dns.servers) {
                String name = nameOf(dns, a);
                text.append("\n• ").append(name.isEmpty() ? a.getHostAddress()
                        : activity.getString(R.string.dns_server_named, name, a.getHostAddress()));
            }
            text.append("\n\n").append(activity.getString(R.string.dns_details_why, source(dns)));
            text.append("\n\n").append(activity.getString(dns.privateDns == NetworkDns.PrivateDns.OFF ? R.string.dns_private_off
                    : dns.encrypted ? R.string.dns_private_active : R.string.dns_private_unsupported));
        }
        if (dns != null && dns.provider == null) text.append("\n\n").append(activity.getString(R.string.dns_details_exit));
        new MaterialAlertDialogBuilder(activity)
                .setTitle(R.string.dns_title)
                .setMessage(text)
                .setPositiveButton(android.R.string.ok, null)
                .setNeutralButton(R.string.network_settings,
                        (d, w) -> activity.startActivity(new Intent(Settings.ACTION_WIRELESS_SETTINGS)))
                .show();
    }
}
