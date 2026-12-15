package dev.meshmux.model;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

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
        assertEquals("peer_addresses", c.reason);
        assertNull(s.exit);
    }

    @Test
    public void devicesAndExitNodes() throws Exception {
        CoreStatus s = CoreStatus.parse("{ \"profiles\": [ { \"id\": \"a1\", \"state\": \"connected\", "
                + "\"account\": { \"name\": \"alice@example.com\", \"sso\": true }, \"devices\": [ "
                + "{ \"id\": \"nas.netbird.cloud\", \"latency_ms\": 0.4, \"name\": \"nas\", \"online\": null, \"dns\": \"nas.netbird.cloud\", "
                + "\"v4\": \"100.64.0.5\", \"v6\": null, \"network_v4\": \"100.64.0.5\", \"qualified\": false, "
                + "\"qualified_name\": \"nas.work.netbird6\", \"override\": null, \"collisions\": [ "
                + "{ \"profile\": \"b2\", \"peer\": \"pc.netbird.cloud\", \"addrs\": [\"100.64.0.5\"], \"other_wins\": true } ] } ],"
                + " \"exit_nodes\": [ { \"id\": \"gw\", \"name\": \"gw\", \"peers\": [\"nas.netbird.cloud\"] } ] } ],"
                + " \"exit_node\": { \"profile\": \"a1\", \"node\": \"gw\", \"active\": true, \"offered\": true } }");
        CoreStatus.Device d = s.get("a1").device("nas.netbird.cloud");
        assertNull("unknown is not offline", d.online);
        assertEquals("100.64.0.5", d.v4);
        assertNull(d.v6);
        assertEquals(0.4, d.latencyMs, 0);
        assertTrue(s.get("a1").account.sso);
        assertEquals("alice@example.com", s.get("a1").account.name);
        assertTrue(d.needsDecision());
        assertTrue(d.needsDecision("100.64.0.5"));
        assertFalse("only the shared address", d.needsDecision("fd00::5"));
        assertTrue(d.collisions.get(0).otherWins);
        assertEquals("pc.netbird.cloud", d.collisions.get(0).device);
        assertEquals(Arrays.asList("nas.netbird.cloud"), s.get("a1").exitNodes.get(0).devices);
        assertNull("its only device may or may not be online", s.get("a1").exitOnline("gw"));
        assertTrue(s.exit.active && s.exit.offered);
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
        assertEquals("192.168.1.1", DnsServers.format(InetAddress.getByName("192.168.1.1"), 7));
        assertEquals("[2001:db8:0:0:0:0:0:1]:53", DnsServers.format(InetAddress.getByName("2001:db8::1"), 7));
        java.util.List<InetAddress> list = Arrays.asList(InetAddress.getByName("fe80::1"), InetAddress.getByName("1.1.1.1"));
        assertEquals(Arrays.asList("[fe80:0:0:0:0:0:0:1%7]:53", "1.1.1.1"), Arrays.asList(DnsServers.format(list, 7)));
        assertEquals(Arrays.asList("1.1.1.1"), Arrays.asList(DnsServers.format(list, 0)));
    }
}
