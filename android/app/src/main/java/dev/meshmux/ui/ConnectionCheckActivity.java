package dev.meshmux.ui;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.widget.TextView;


import com.google.android.material.appbar.MaterialToolbar;

import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.util.Arrays;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import org.json.JSONException;
import org.json.JSONObject;

import dev.meshmux.BuildInfo;
import dev.meshmux.R;
import dev.meshmux.Repository;
import dev.meshmux.core.CoreSession;
import dev.meshmux.service.SystemVpn;

/**
 * Shows where name lookups get stuck: in the app's own lookups, in sending to the network's DNS
 * servers, or between other apps and the tunnel. The text is meant to be copied into a bug report;
 * it has no account or device names. An error may include the address of a DNS server.
 */
public final class ConnectionCheckActivity extends BaseActivity {
    private static final String TEST_NAME = "login.netbird.io";

    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());
    private ConnectivityManager cm;
    private TextView report;
    private String tests = "running\u2026\n";

    private final Runnable refresh = new Runnable() {
        @Override
        public void run() {
            report.setText(text());
            main.postDelayed(this, 1000);
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_report);
        MaterialToolbar toolbar = findViewById(R.id.toolbar);
        toolbar.setTitle(R.string.connection_check);
        this.<TextView>findViewById(R.id.help).setText(R.string.connection_check_help);
        toolbar.setNavigationOnClickListener(v -> finish());
        cm = getSystemService(ConnectivityManager.class);
        report = findViewById(R.id.report);
        findViewById(R.id.copy).setOnClickListener(v -> getSystemService(ClipboardManager.class)
                .setPrimaryClip(ClipData.newPlainText("meshmux", text())));
        findViewById(R.id.share).setOnClickListener(v -> startActivity(Intent.createChooser(
                new Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, text()), null)));
        worker.execute(() -> {
            String result = runTests();
            main.post(() -> tests = result);
        });
    }

    @Override
    protected void onStart() {
        super.onStart();
        refresh.run();
    }

    @Override
    protected void onStop() {
        main.removeCallbacks(refresh);
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        worker.shutdownNow();
        super.onDestroy();
    }

    private String text() {
        StringBuilder sb = new StringBuilder();
        sb.append("meshmux ").append(BuildInfo.version(this)).append(", Android ").append(Build.VERSION.RELEASE)
                .append(" (API ").append(Build.VERSION.SDK_INT).append(")\n");
        sb.append("Block connections without VPN: ").append(SystemVpn.blocksOtherTraffic()).append('\n');
        sb.append("Private DNS: ").append(Settings.Global.getString(getContentResolver(), "private_dns_mode")).append('\n');

        sb.append("\nNetworks\n");
        for (Network n : cm.getAllNetworks()) {
            NetworkCapabilities caps = cm.getNetworkCapabilities(n);
            LinkProperties lp = cm.getLinkProperties(n);
            if (caps == null || lp == null) continue;
            boolean vpn = caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN);
            sb.append(n.equals(cm.getActiveNetwork()) ? "* " : "  ").append(vpn ? "VPN"
                    : caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ? "Wi-Fi"
                    : caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) ? "mobile" : "other");
            sb.append(caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) ? ", validated" : ", NOT validated");
            boolean v4 = false, v6 = false;
            for (LinkAddress a : lp.getLinkAddresses()) {
                if (a.getAddress() instanceof Inet4Address) v4 = true;
                else if (!a.getAddress().isLinkLocalAddress()) v6 = true;
            }
            sb.append(v4 ? ", IPv4" : "").append(v6 ? ", IPv6" : "");
            sb.append(", ").append(lp.getDnsServers().size()).append(" DNS server(s), MTU ").append(lp.getMtu()).append('\n');
        }

        sb.append("\nThis app's own lookups of ").append(TEST_NAME).append('\n').append(tests);

        sb.append("\nOther apps' lookups through meshmux\n");
        CoreSession s = Repository.get(this).session();
        String json = s == null ? null : s.diagnostics();
        if (json == null) return sb.append("  meshmux isn't running\n").toString();
        try {
            JSONObject d = new JSONObject(json);
            sb.append("  packets from apps: ").append(d.optLong("tun_packets"));
            sb.append("\n  lookups passed on: ").append(d.optLong("dns_forwarded"));
            sb.append("\n  answered: ").append(d.optLong("dns_answered"));
            sb.append("\n  answered from your networks: ").append(d.optLong("dns_local"));
            sb.append("\n  refused by Android's resolver: ").append(d.optLong("dns_host_failed"));
            sb.append("\n  failed: ").append(d.optLong("dns_failed"));
            sb.append("\n  TCP packets to our resolver (unsupported): ").append(d.optLong("dns_tcp"));
            if (!d.isNull("dns_last_error")) sb.append("\n  last error: ").append(d.optString("dns_last_error"));
            sb.append('\n');
        } catch (JSONException e) {
            sb.append("  ").append(json).append('\n');
        }
        return sb.toString();
    }

    // ---- on the worker thread ----

    private String runTests() {
        StringBuilder sb = new StringBuilder("  Android's resolver: ");
        long start = System.nanoTime();
        try {
            int n = InetAddress.getAllByName(TEST_NAME).length;
            sb.append("ok, ").append(n).append(" addresses");
        } catch (IOException | RuntimeException e) {
            sb.append("FAILED, ").append(e.getClass().getSimpleName());
        }
        sb.append(", ").append((System.nanoTime() - start) / 1_000_000).append(" ms\n");

        LinkProperties lp = cm.getLinkProperties(cm.getActiveNetwork());
        int i = 0;
        if (lp != null) for (InetAddress server : lp.getDnsServers()) {
            sb.append("  own socket to DNS server ").append(++i).append(server instanceof Inet4Address ? " (IPv4" : " (IPv6")
                    .append(server.isSiteLocalAddress() ? ", local" : "").append("): ").append(ask(server)).append('\n');
        }
        return sb.toString();
    }

    private static String ask(InetAddress server) {
        byte[] query = query();
        long start = System.nanoTime();
        try (DatagramSocket socket = new DatagramSocket()) {
            socket.setSoTimeout(3000);
            socket.send(new DatagramPacket(query, query.length, server, 53));
            DatagramPacket reply = new DatagramPacket(new byte[4096], 4096);
            socket.receive(reply);
            int rcode = reply.getData()[3] & 0xf;
            return "ok, rcode " + rcode + ", " + reply.getLength() + " bytes, " + (System.nanoTime() - start) / 1_000_000 + " ms";
        } catch (IOException | RuntimeException e) {
            return "FAILED, " + e.getClass().getSimpleName() + ": " + e.getMessage();
        }
    }

    /** An A query for TEST_NAME. */
    private static byte[] query() {
        byte[] out = new byte[512];
        int at = 12;
        out[0] = 0x4d;
        out[1] = 0x4d;
        out[2] = 1; // recursion desired
        out[5] = 1; // one question
        for (String label : TEST_NAME.split("\\.")) {
            out[at++] = (byte) label.length();
            for (char c : label.toCharArray()) out[at++] = (byte) c;
        }
        at++;
        out[at + 1] = 1; // A
        out[at + 3] = 1; // IN
        return Arrays.copyOf(out, at + 4);
    }
}
