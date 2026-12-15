package dev.meshmux.model;

import java.net.Inet6Address;
import java.net.InetAddress;
import java.util.ArrayList;
import java.util.List;

/** Formats resolvers for MeshMux.setUpstreamDns: "192.168.1.1" or "[2001:db8::1]:53". */
public final class DnsServers {
    private DnsServers() {}

    /** @param ifIndex interface the resolver belongs to; link-local addresses mean nothing without it */
    public static String format(InetAddress a, int ifIndex) {
        String host = a.getHostAddress();
        int pct = host.indexOf('%');
        if (pct >= 0) host = host.substring(0, pct); // a name or number we can't rely on
        if (!(a instanceof Inet6Address)) return host;
        return "[" + host + (a.isLinkLocalAddress() ? "%" + ifIndex : "") + "]:53";
    }

    /** @param ifIndex 0 if unknown, which leaves out link-local resolvers */
    public static String[] format(List<InetAddress> addrs, int ifIndex) {
        List<String> out = new ArrayList<>();
        for (InetAddress a : addrs) {
            if (a instanceof Inet6Address && a.isLinkLocalAddress() && ifIndex == 0) continue;
            out.add(format(a, ifIndex));
        }
        return out.toArray(new String[0]);
    }
}
