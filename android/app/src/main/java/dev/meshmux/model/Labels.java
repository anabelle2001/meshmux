package dev.meshmux.model;

import java.util.Locale;

/** Rules for profile labels: one DNS label, the same check as the core's {@code valid_label}. */
public final class Labels {
    public static final int MAX_LENGTH = 63;

    private Labels() {}

    public static boolean isValid(String label) {
        if (label == null || label.isEmpty() || label.length() > MAX_LENGTH) return false;
        for (int i = 0; i < label.length(); i++) {
            char c = label.charAt(i);
            boolean ok = (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-';
            if (!ok) return false;
        }
        return label.charAt(0) != '-' && label.charAt(label.length() - 1) != '-';
    }

    /**
     * A best-effort label from a display name: lowercase, runs of other characters become one
     * hyphen, no hyphen at either end, at most 63 characters. May return "" (e.g. for "!!!").
     */
    public static String fromName(String name) {
        if (name == null) return "";
        String lower = name.toLowerCase(Locale.ROOT);
        StringBuilder sb = new StringBuilder();
        boolean pendingHyphen = false;
        for (int i = 0; i < lower.length(); i++) {
            char c = lower.charAt(i);
            boolean ok = (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9');
            if (ok) {
                if (pendingHyphen && sb.length() > 0) sb.append('-');
                pendingHyphen = false;
                sb.append(c);
            } else {
                pendingHyphen = true;
            }
            if (sb.length() >= MAX_LENGTH) break;
        }
        String s = sb.length() > MAX_LENGTH ? sb.substring(0, MAX_LENGTH) : sb.toString();
        while (s.endsWith("-")) s = s.substring(0, s.length() - 1);
        return s;
    }

    /** The DNS suffix of Qualified names for a kind, e.g. "netbird6". Matches the core's Kind::qualified_suffix. */
    public static String qualifiedSuffix(String kind) {
        return kind + "6";
    }

    /** Example Qualified name, e.g. "&lt;peer&gt;.work.netbird6". */
    public static String qualifiedExample(String kind, String label) {
        return "<peer>." + (label == null || label.isEmpty() ? "<label>" : label) + "." + qualifiedSuffix(kind);
    }
}
