package dev.meshmux.model;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;

import java.net.InetAddress;
import java.util.Arrays;

import org.junit.Test;

/** Parses the examples from docs/jni.md. */
public class CoreJsonParsingTest {
    @Test
    public void status() throws Exception {
        CoreStatus s = CoreStatus.parse("{ \"profiles\": [ { \"id\": \"a1\", \"state\": \"connected\", "
                + "\"address\": \"fd12:3456:789a:1::646c:7dd7\", \"login_url\": null, \"error\": null, \"peers\": 4 } ],"
                + " \"conflicts\": [ { \"winner\": \"b2\", \"loser\": \"c3\", "
                + "\"reason\": { \"kind\": \"peer_addresses\", \"addrs\": [\"100.64.0.5\"] } } ] }");
        CoreStatus.ProfileStatus p = s.get("a1");
        assertEquals("connected", p.state);
        assertEquals("fd12:3456:789a:1::646c:7dd7", p.address);
        assertNull(p.loginUrl);
        assertNull(p.error);
        assertEquals(4, p.peers);
        CoreStatus.Conflict c = s.conflicts.get(0);
        assertEquals("b2", c.winner);
        assertEquals("c3", c.loser);
        assertEquals("peer_addresses", c.reasonKind);
        assertEquals("addrs 100.64.0.5", c.reasonDetail);
    }

    @Test
    public void vpnConfig() throws Exception {
        VpnConfig c = VpnConfig.parse("{ \"mtu\": 1280, \"addresses\": [ "
                + "{ \"addr\": \"fd12:3456:789a::1\", \"prefix_len\": 64 },"
                + "{ \"addr\": \"100.90.0.1\", \"prefix_len\": 32 } ],"
                + " \"routes\": [ \"fd12:3456:789a::/48\", \"2000::/128\", \"100.64.0.0/10\" ],"
                + " \"dns_servers\": [ \"fd12:3456:789a::53\" ] }");
        assertEquals(1280, c.mtu);
        assertEquals("fd12:3456:789a::1/64", c.addresses.get(0).toString());
        assertEquals("100.90.0.1/32", c.addresses.get(1).toString());
        assertEquals("fd12:3456:789a::", c.routes.get(0).addr);
        assertEquals(48, c.routes.get(0).prefixLen);
        assertEquals(128, c.routes.get(1).prefixLen);
        assertEquals("100.64.0.0/10", c.routes.get(2).toString());
        assertEquals(Arrays.asList("fd12:3456:789a::53"), c.dnsServers);
    }

    @Test
    public void dnsFormatting() throws Exception {
        assertEquals("192.168.1.1", DnsServers.format(InetAddress.getByName("192.168.1.1")));
        assertEquals("[2001:db8:0:0:0:0:0:1]:53", DnsServers.format(InetAddress.getByName("2001:db8::1")));
        String[] out = DnsServers.format(Arrays.asList(
                InetAddress.getByName("fe80::1"), InetAddress.getByName("1.1.1.1")));
        assertEquals(Arrays.asList("1.1.1.1"), Arrays.asList(out));
    }
}
