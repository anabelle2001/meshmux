package dev.meshmux.model;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Parsed form of MeshMux.status() (docs/jni.md). */
public final class CoreStatus {
    public static final CoreStatus EMPTY = new CoreStatus(Collections.emptyMap(), Collections.emptyList());

    public static final class ProfileStatus {
        public final String id;
        public final String state;
        public final String address;
        public final String loginUrl;
        public final String error;
        public final int peers;
        /** How to reach each peer from this device (qualified names in Qualified mode). */
        public final List<String> peerNames;

        ProfileStatus(String id, String state, String address, String loginUrl, String error, int peers) {
            this(id, state, address, loginUrl, error, peers, Collections.emptyList());
        }

        ProfileStatus(String id, String state, String address, String loginUrl, String error, int peers,
                List<String> peerNames) {
            this.id = id;
            this.state = state;
            this.address = address;
            this.loginUrl = loginUrl;
            this.error = error;
            this.peers = peers;
            this.peerNames = peerNames;
        }
    }

    public static final class Conflict {
        public final String winner;
        public final String loser;
        public final String reasonKind;
        /** The reason object minus "kind", flattened to "key value" text, e.g. "addr 100.64.0.5". */
        public final String reasonDetail;

        Conflict(String winner, String loser, String reasonKind, String reasonDetail) {
            this.winner = winner;
            this.loser = loser;
            this.reasonKind = reasonKind;
            this.reasonDetail = reasonDetail;
        }
    }

    public final Map<String, ProfileStatus> profiles;
    public final List<Conflict> conflicts;

    private CoreStatus(Map<String, ProfileStatus> profiles, List<Conflict> conflicts) {
        this.profiles = profiles;
        this.conflicts = conflicts;
    }

    public ProfileStatus get(String id) {
        return profiles.get(id);
    }

    public static CoreStatus parse(String json) throws JSONException {
        JSONObject o = new JSONObject(json);
        Map<String, ProfileStatus> map = new HashMap<>();
        JSONArray ps = o.optJSONArray("profiles");
        if (ps != null) {
            for (int i = 0; i < ps.length(); i++) {
                JSONObject p = ps.getJSONObject(i);
                String id = p.getString("id");
                List<String> names = new ArrayList<>();
                JSONArray pn = p.optJSONArray("peer_names");
                if (pn != null) {
                    for (int j = 0; j < pn.length(); j++) names.add(pn.getString(j));
                }
                map.put(id, new ProfileStatus(id, optStr(p, "state"), optStr(p, "address"),
                        optStr(p, "login_url"), optStr(p, "error"), p.optInt("peers", 0), names));
            }
        }
        List<Conflict> conflicts = new ArrayList<>();
        JSONArray cs = o.optJSONArray("conflicts");
        if (cs != null) {
            for (int i = 0; i < cs.length(); i++) {
                JSONObject c = cs.getJSONObject(i);
                JSONObject r = c.optJSONObject("reason");
                String kind = r == null ? null : optStr(r, "kind");
                StringBuilder detail = new StringBuilder();
                if (r != null) {
                    for (java.util.Iterator<String> it = r.keys(); it.hasNext(); ) {
                        String k = it.next();
                        if (k.equals("kind")) continue;
                        if (detail.length() > 0) detail.append(", ");
                        detail.append(k).append(' ').append(summarize(r.opt(k)));
                    }
                }
                conflicts.add(new Conflict(optStr(c, "winner"), optStr(c, "loser"), kind, detail.toString()));
            }
        }
        return new CoreStatus(Collections.unmodifiableMap(map), Collections.unmodifiableList(conflicts));
    }

    /** Lists show at most three items, e.g. "100.64.0.5, 100.64.0.6, 100.64.0.7 and 9 more". */
    static String summarize(Object value) {
        if (!(value instanceof JSONArray)) return String.valueOf(value);
        JSONArray a = (JSONArray) value;
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < Math.min(3, a.length()); i++) {
            if (i > 0) sb.append(", ");
            sb.append(a.opt(i));
        }
        if (a.length() > 3) sb.append(" and ").append(a.length() - 3).append(" more");
        return sb.toString();
    }

    /** Like optString, but JSON null and missing both give Java null. */
    static String optStr(JSONObject o, String key) {
        if (!o.has(key) || o.isNull(key)) return null;
        return o.optString(key, null);
    }
}
