package dev.meshmux.model;

import org.json.JSONException;
import org.json.JSONObject;

/** The exit node for the whole phone. Immutable. */
public final class ExitChoice {
    public final String profile;
    public final String node;
    /** As last seen; kept so it can be shown while the network is down. */
    public final String name;

    public ExitChoice(String profile, String node, String name) {
        this.profile = profile;
        this.node = node;
        this.name = name;
    }

    public JSONObject toJson() throws JSONException {
        return new JSONObject().put("profile", profile).put("node", node).put("name", name);
    }

    static ExitChoice fromJson(JSONObject o) throws JSONException {
        return new ExitChoice(o.getString("profile"), o.getString("node"), o.optString("name", o.getString("node")));
    }
}
