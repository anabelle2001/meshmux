package dev.meshmux.model;

import java.net.Inet6Address;
import java.net.InetAddress;
import java.util.ArrayList;
import java.util.List;

/** Formats resolvers for MeshMux.setUpstreamDns: "192.168.1.1" or "[2001:db8::1]:53". */
public final class DnsServers {
    private DnsServers() {}

    public static String format(InetAddress a) {
        String host = a.getHostAddress();
        int pct = host.indexOf('%');
        if (pct >= 0) host = host.substring(0, pct); // drop the scope; link-local v6 won't work anyway
        return a instanceof Inet6Address ? "[" + host + "]:53" : host;
    }

    public static String[] format(List<InetAddress> addrs) {
        List<String> out = new ArrayList<>();
        for (InetAddress a : addrs) {
            if (a.isLinkLocalAddress() && a instanceof Inet6Address) continue;
            out.add(format(a));
        }
        return out.toArray(new String[0]);
    }
}
