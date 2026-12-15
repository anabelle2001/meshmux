package dev.meshmux.model;

import java.util.Iterator;
import java.util.Map;
import java.util.TreeMap;

import org.json.JSONException;
import org.json.JSONObject;

/** One overlay-network account, as stored by the app. */
public final class Profile {
    public static final String KIND_NETBIRD = "netbird";
    public static final String KIND_TAILSCALE = "tailscale";

    public static final String MODE_OFF = "off";
    public static final String MODE_QUALIFIED = "qualified";
    public static final String MODE_ON = "on";

    public static final String QUALIFIED_DEVICE = "qualified";
    public static final String IGNORE_DEVICE = "ignore";

    public static final String DEFAULT_MANAGEMENT_URL = "https://api.netbird.io:443";

    public String id;
    public String kind = KIND_NETBIRD;
    public String name = "";
    public String label = "";
    public String mode = MODE_OFF;
    /** 1..65535, assigned once at creation, never reused. */
    public int slot;
    public String hostname = "";
    /** Join with the setup or auth key instead of signing in through the browser. */
    public boolean useKey;
    // NetBird
    public String managementUrl = DEFAULT_MANAGEMENT_URL;
    public String setupKey = "";
    // Tailscale
    public String controlUrl = "";
    public String authKey = "";
    /** Who the network said this device belongs to when it last connected; null or "" if unknown. */
    public String account;
    /** Whether that was a browser login rather than a key. Null before the first connection. */
    public Boolean sso;
    /** Per-device collision decisions: device id -> {@link #QUALIFIED_DEVICE} or {@link #IGNORE_DEVICE}. */
    public final Map<String, String> overrides = new TreeMap<>();

    public Profile copy() {
        try {
            return fromJson(toJson());
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }

    public boolean isNetbird() {
        return KIND_NETBIRD.equals(kind);
    }

    public String displayName() {
        return name == null || name.isEmpty() ? label : name;
    }

    /** Storage form (everything the app knows). */
    public JSONObject toJson() throws JSONException {
        JSONObject o = new JSONObject();
        o.put("id", id);
        o.put("kind", kind);
        o.put("name", name);
        o.put("label", label);
        o.put("mode", mode);
        o.put("slot", slot);
        o.put("hostname", hostname);
        o.put("use_key", useKey);
        o.put("management_url", managementUrl);
        o.put("setup_key", setupKey);
        o.put("control_url", controlUrl);
        o.put("auth_key", authKey);
        o.put("overrides", new JSONObject(overrides));
        o.put("account", account); // null leaves it out
        o.put("sso", sso);
        return o;
    }

    public static Profile fromJson(JSONObject o) throws JSONException {
        Profile p = new Profile();
        p.id = o.getString("id");
        p.kind = o.getString("kind");
        p.name = o.optString("name", "");
        p.label = o.getString("label");
        p.mode = o.optString("mode", MODE_OFF);
        p.slot = o.getInt("slot");
        p.hostname = o.optString("hostname", "");
        p.managementUrl = o.optString("management_url", DEFAULT_MANAGEMENT_URL);
        p.setupKey = o.optString("setup_key", "");
        p.controlUrl = o.optString("control_url", "");
        p.authKey = o.optString("auth_key", "");
        // Before there was a choice, a key was used if there was one.
        p.useKey = o.optBoolean("use_key", !(p.isNetbird() ? p.setupKey : p.authKey).isEmpty());
        p.account = o.has("account") ? o.getString("account") : null;
        p.sso = o.has("sso") ? o.getBoolean("sso") : null;
        JSONObject ov = o.optJSONObject("overrides");
        if (ov != null) {
            for (Iterator<String> it = ov.keys(); it.hasNext(); ) {
                String device = it.next();
                p.overrides.put(device, ov.getString(device));
            }
        }
        return p;
    }

    /** The core's form, one element of the setProfiles array (docs/jni.md). */
    public JSONObject toCoreJson() throws JSONException {
        JSONObject backend = new JSONObject();
        if (!hostname.isEmpty()) backend.put("hostname", hostname);
        if (isNetbird()) {
            if (!managementUrl.isEmpty()) backend.put("management_url", managementUrl);
            if (useKey && !setupKey.isEmpty()) backend.put("setup_key", setupKey);
        } else {
            if (!controlUrl.isEmpty()) backend.put("control_url", controlUrl);
            if (useKey && !authKey.isEmpty()) backend.put("auth_key", authKey);
        }
        JSONObject o = new JSONObject();
        o.put("id", id);
        o.put("kind", kind);
        o.put("label", label);
        o.put("mode", mode);
        o.put("slot", slot);
        o.put("backend", backend);
        o.put("overrides", new JSONObject(overrides));
        return o;
    }
}
