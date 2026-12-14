package dev.meshmux.model;

import java.util.Random;

/** The per-install RFC 4193 prefix: "fd" + 40 random bits, as an IPv6 /48 like "fd12:3456:789a::". */
public final class UlaPrefix {
    private UlaPrefix() {}

    /** Generates a new prefix. Pass a {@link java.security.SecureRandom} in production. */
    public static String generate(Random random) {
        byte[] bits = new byte[5];
        random.nextBytes(bits);
        return format(bits);
    }

    /** Formats 40 bits (5 bytes) as the canonical (RFC 5952) text of fdXX:XXXX:XXXX::/48. */
    public static String format(byte[] bits) {
        if (bits.length != 5) throw new IllegalArgumentException("need 5 bytes");
        int g1 = 0xfd00 | (bits[0] & 0xff);
        int g2 = ((bits[1] & 0xff) << 8) | (bits[2] & 0xff);
        int g3 = ((bits[3] & 0xff) << 8) | (bits[4] & 0xff);
        String h1 = Integer.toHexString(g1);
        if (g2 == 0 && g3 == 0) return h1 + "::";
        if (g3 == 0) return h1 + ":" + Integer.toHexString(g2) + "::";
        return h1 + ":" + Integer.toHexString(g2) + ":" + Integer.toHexString(g3) + "::";
    }
}
