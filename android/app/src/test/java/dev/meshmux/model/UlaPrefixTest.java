package dev.meshmux.model;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import java.net.InetAddress;
import java.security.SecureRandom;

import org.junit.Test;

public class UlaPrefixTest {
    private static byte[] b(int... v) {
        byte[] out = new byte[v.length];
        for (int i = 0; i < v.length; i++) out[i] = (byte) v[i];
        return out;
    }

    @Test
    public void formats() {
        assertEquals("fd12:3456:789a::", UlaPrefix.format(b(0x12, 0x34, 0x56, 0x78, 0x9a)));
        assertEquals("fdff:ffff:ffff::", UlaPrefix.format(b(0xff, 0xff, 0xff, 0xff, 0xff)));
        // RFC 5952: no leading zeros, compress the longest zero run.
        assertEquals("fd00:12:3::", UlaPrefix.format(b(0x00, 0x00, 0x12, 0x00, 0x03)));
        assertEquals("fd01:0:1::", UlaPrefix.format(b(0x01, 0, 0, 0, 1)));
        assertEquals("fd01:1::", UlaPrefix.format(b(0x01, 0, 1, 0, 0)));
        assertEquals("fd00::", UlaPrefix.format(b(0, 0, 0, 0, 0)));
    }

    @Test
    public void generatedPrefixIsAnFdSlash48() throws Exception {
        SecureRandom r = new SecureRandom();
        for (int i = 0; i < 200; i++) {
            String p = UlaPrefix.generate(r);
            assertTrue(p, p.startsWith("fd") && p.endsWith("::"));
            byte[] addr = InetAddress.getByName(p).getAddress();
            assertEquals(16, addr.length);
            assertEquals((byte) 0xfd, addr[0]);
            for (int j = 6; j < 16; j++) assertEquals(0, addr[j]);
        }
    }
}
