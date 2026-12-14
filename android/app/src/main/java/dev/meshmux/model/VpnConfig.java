package dev.meshmux.model;

import java.util.ArrayList;
import java.util.List;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Parsed form of MeshMux.vpnConfig() (docs/jni.md). */
public final class VpnConfig {
    public static final class Prefix {
        public final String addr;
        public final int prefixLen;

        public Prefix(String addr, int prefixLen) {
            this.addr = addr;
            this.prefixLen = prefixLen;
        }

        /** Parses "addr/len". */
        public static Prefix parse(String cidr) {
            int slash = cidr.lastIndexOf('/');
            if (slash < 0) throw new IllegalArgumentException("not a prefix: " + cidr);
            return new Prefix(cidr.substring(0, slash), Integer.parseInt(cidr.substring(slash + 1)));
        }

        @Override
        public String toString() {
            return addr + "/" + prefixLen;
        }
    }

    public int mtu;
    public final List<Prefix> addresses = new ArrayList<>();
    public final List<Prefix> routes = new ArrayList<>();
    public final List<String> dnsServers = new ArrayList<>();

    public static VpnConfig parse(String json) throws JSONException {
        JSONObject o = new JSONObject(json);
        VpnConfig c = new VpnConfig();
        c.mtu = o.optInt("mtu", 1280);
        JSONArray a = o.optJSONArray("addresses");
        if (a != null) {
            for (int i = 0; i < a.length(); i++) {
                JSONObject x = a.getJSONObject(i);
                c.addresses.add(new Prefix(x.getString("addr"), x.getInt("prefix_len")));
            }
        }
        JSONArray r = o.optJSONArray("routes");
        if (r != null) for (int i = 0; i < r.length(); i++) c.routes.add(Prefix.parse(r.getString(i)));
        JSONArray d = o.optJSONArray("dns_servers");
        if (d != null) for (int i = 0; i < d.length(); i++) c.dnsServers.add(d.getString(i));
        return c;
    }
}
