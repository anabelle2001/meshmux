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
    public static final CoreStatus EMPTY = new CoreStatus(Collections.emptyMap(), Collections.emptyList(), null);

    public static final class ProfileStatus {
        public final String id, state, address, loginUrl, error;
        /** What the login page asks to compare, or null. */
        public final String loginCode;
        public final int peers;
        /** Null until connected. */
        public final Account account;
        public final List<Device> devices;
        public final List<ExitNode> exitNodes;
        /** Other currently-On profiles sharing addresses with this profile. */
        public final List<OnBlocker> onBlockedBy;

        ProfileStatus(JSONObject o) throws JSONException {
            id = o.getString("id");
            state = optStr(o, "state");
            address = optStr(o, "address");
            loginUrl = optStr(o, "login_url");
            loginCode = optStr(o, "login_code");
            error = optStr(o, "error");
            peers = o.optInt("peers", 0);
            JSONObject a = o.optJSONObject("account");
            account = a == null ? null : new Account(optStr(a, "name"), a.optBoolean("sso"));
            devices = list(o, "devices", Device::new);
            exitNodes = list(o, "exit_nodes", ExitNode::new);
            onBlockedBy = list(o, "on_blocked_by", OnBlocker::new);
        }

        public boolean connected() {
            return "connected".equals(state);
        }

        /** Signed in, but an admin of the network has to let this device in first. */
        public boolean needsApproval() {
            return "needs_approval".equals(state);
        }

        public boolean needsLogin() {
            return "needs_login".equals(state);
        }

        /** It won't connect without the user doing something. */
        public boolean failed() {
            return needsLogin() || "error".equals(state) || (error != null && !connected());
        }

        public Device device(String deviceId) {
            for (Device d : devices) if (d.id.equals(deviceId)) return d;
            return null;
        }

        /** Whether any device behind an exit node is online; null if that isn't known. */
        public Boolean exitOnline(String nodeId) {
            Boolean result = null;
            for (ExitNode x : exitNodes) {
                if (!x.id.equals(nodeId)) continue;
                boolean allKnown = !x.devices.isEmpty();
                for (String id : x.devices) {
                    Device d = device(id);
                    if (d == null || d.online == null) allKnown = false;
                    else if (d.online) return true;
                }
                result = allKnown ? false : null;
            }
            return result;
        }
    }

    /** Whose device this is on a network. */
    public static final class Account {
        /** An email address or the like; null if the network doesn't say. */
        public final String name;
        /** Signed in through the browser, rather than with a key. */
        public final boolean sso;

        Account(String name, boolean sso) {
            this.name = name;
            this.sso = sso;
        }
    }

    /** One device on a network, and how to reach it from here. */
    public static final class Device {
        /** The network's own name for it; the key for {@link Profile#overrides}. */
        public final String id;
        public final String name;
        /** Null when the network can't tell. */
        public final Boolean online;
        /** Its traffic takes a detour through a relay server. Null when there's no connection. */
        public final Boolean relayed;
        /** What works from this phone, in the profile's current mode. Null if nothing does. */
        public final String dns, v4, v6;
        /** Its addresses inside its own network. */
        public final String networkV4, networkV6;
        /** These work in every mode but Off. */
        public final String qualifiedName, qualifiedV6;
        public final boolean qualified;
        /** Round trip in milliseconds, or null if not measured lately. */
        public final Double latencyMs;
        /** {@link Profile#QUALIFIED_DEVICE}, {@link Profile#IGNORE_DEVICE} or null. */
        public final String override;
        public final List<Collision> collisions;
        /** Transport, NAT traversal and crypto metadata, or null if unavailable. */
        public final ConnectionInfo connection;

        Device(JSONObject o) throws JSONException {
            id = o.getString("id");
            name = o.optString("name", id);
            online = o.has("online") && !o.isNull("online") ? o.getBoolean("online") : null;
            relayed = o.has("relayed") && !o.isNull("relayed") ? o.getBoolean("relayed") : null;
            dns = optStr(o, "dns");
            v4 = optStr(o, "v4");
            v6 = optStr(o, "v6");
            networkV4 = optStr(o, "network_v4");
            networkV6 = optStr(o, "network_v6");
            qualifiedName = optStr(o, "qualified_name");
            qualifiedV6 = optStr(o, "qualified_v6");
            qualified = o.optBoolean("qualified");
            latencyMs = o.has("latency_ms") && !o.isNull("latency_ms") ? o.getDouble("latency_ms") : null;
            override = optStr(o, "override");
            collisions = list(o, "collisions", Collision::new);
            JSONObject ci = o.optJSONObject("connection");
            connection = ci == null ? null : new ConnectionInfo(ci);
        }

        /** An address collision the user hasn't decided about. */
        public boolean needsDecision() {
            return !collisions.isEmpty() && override == null;
        }

        /** Like {@link #needsDecision()}, for one of its addresses. */
        public boolean needsDecision(String address) {
            if (override != null) return false;
            for (Collision c : collisions) if (c.addresses.contains(address)) return true;
            return false;
        }
    }

    /** Transport, NAT traversal and crypto details for a peer connection. */
    public static final class ConnectionInfo {
        public final String protocol, crypto, natTraversal, localEndpoint, remoteEndpoint, relay;
        public final String localIceType, remoteIceType;
        public final Boolean postQuantum;
        public final Long lastHandshake, rxBytes, txBytes;

        ConnectionInfo(JSONObject o) {
            protocol = optStr(o, "protocol");
            crypto = optStr(o, "crypto");
            natTraversal = optStr(o, "nat_traversal");
            localEndpoint = optStr(o, "local_endpoint");
            remoteEndpoint = optStr(o, "remote_endpoint");
            relay = optStr(o, "relay");
            localIceType = optStr(o, "local_ice_type");
            remoteIceType = optStr(o, "remote_ice_type");
            postQuantum = o.has("post_quantum") && !o.isNull("post_quantum") ? o.optBoolean("post_quantum") : null;
            lastHandshake = o.has("last_handshake") && !o.isNull("last_handshake") ? o.optLong("last_handshake") : null;
            rxBytes = o.has("rx_bytes") && !o.isNull("rx_bytes") ? o.optLong("rx_bytes") : null;
            txBytes = o.has("tx_bytes") && !o.isNull("tx_bytes") ? o.optLong("tx_bytes") : null;
        }
    }

    /** Another On profile whose shared addresses prevent this profile from turning fully On. */
    public static final class OnBlocker {
        public final String profile;
        public final List<String> addresses;

        OnBlocker(JSONObject o) throws JSONException {
            profile = o.getString("profile");
            addresses = strings(o, "addrs");
        }
    }

    /** Another network's device with the same address. */
    public static final class Collision {
        public final String profile, device;
        public final List<String> addresses;
        /** Whether the address reaches the other device rather than this one. */
        public final boolean otherWins;

        Collision(JSONObject o) throws JSONException {
            profile = o.getString("profile");
            device = o.getString("peer");
            addresses = strings(o, "addrs");
            otherWins = o.optBoolean("other_wins");
        }
    }

    /** A way out to the internet offered by a network. */
    public static final class ExitNode {
        public final String id, name;
        /** Ids of the devices that provide it. */
        public final List<String> devices;

        ExitNode(JSONObject o) throws JSONException {
            id = o.getString("id");
            name = o.optString("name", id);
            devices = strings(o, "peers");
        }
    }

    /** The exit node in use. */
    public static final class Exit {
        public final String profile, node, name;
        /** Internet traffic is going into that network. */
        public final boolean active;
        /** Not active, and internet traffic is held back until it is. */
        public final boolean blocked;
        /** The network still offers it. */
        public final boolean offered;

        Exit(JSONObject o) {
            profile = optStr(o, "profile");
            node = optStr(o, "node");
            name = optStr(o, "name");
            active = o.optBoolean("active");
            blocked = o.optBoolean("blocked");
            offered = o.optBoolean("offered");
        }
    }

    /** Two networks overlap; the winner is higher in the list. */
    public static final class Conflict {
        public final String winner, loser;
        /** "prefix" or "peer_addresses". */
        public final String reason;

        Conflict(JSONObject o) {
            winner = optStr(o, "winner");
            loser = optStr(o, "loser");
            JSONObject r = o.optJSONObject("reason");
            reason = r == null ? null : optStr(r, "kind");
        }
    }

    public final Map<String, ProfileStatus> profiles;
    public final List<Conflict> conflicts;
    /** Null if no exit node is chosen. */
    public final Exit exit;

    private CoreStatus(Map<String, ProfileStatus> profiles, List<Conflict> conflicts, Exit exit) {
        this.profiles = profiles;
        this.conflicts = conflicts;
        this.exit = exit;
    }

    public ProfileStatus get(String id) {
        return profiles.get(id);
    }

    public static CoreStatus parse(String json) throws JSONException {
        JSONObject o = new JSONObject(json);
        Map<String, ProfileStatus> map = new HashMap<>();
        for (ProfileStatus p : list(o, "profiles", ProfileStatus::new)) map.put(p.id, p);
        JSONObject exit = o.optJSONObject("exit_node");
        return new CoreStatus(Collections.unmodifiableMap(map), list(o, "conflicts", Conflict::new),
                exit == null ? null : new Exit(exit));
    }

    private interface Parser<T> {
        T parse(JSONObject o) throws JSONException;
    }

    private static <T> List<T> list(JSONObject o, String key, Parser<T> parser) throws JSONException {
        JSONArray a = o.optJSONArray(key);
        List<T> out = new ArrayList<>();
        if (a != null) for (int i = 0; i < a.length(); i++) out.add(parser.parse(a.getJSONObject(i)));
        return Collections.unmodifiableList(out);
    }

    private static List<String> strings(JSONObject o, String key) throws JSONException {
        JSONArray a = o.optJSONArray(key);
        List<String> out = new ArrayList<>();
        if (a != null) for (int i = 0; i < a.length(); i++) out.add(a.getString(i));
        return Collections.unmodifiableList(out);
    }

    /** Like optString, but JSON null and missing both give Java null. */
    static String optStr(JSONObject o, String key) {
        return !o.has(key) || o.isNull(key) ? null : o.optString(key, null);
    }
}
