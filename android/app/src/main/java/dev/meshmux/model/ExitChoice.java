package dev.meshmux.model;

import java.util.Objects;

import org.json.JSONException;
import org.json.JSONObject;

/** One exit-node entry (profile + node id). Immutable. */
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

    public JSONObject toCoreJson() throws JSONException {
        return new JSONObject().put("profile", profile).put("node", node);
    }

    public static ExitChoice fromJson(JSONObject o) throws JSONException {
        return new ExitChoice(o.getString("profile"), o.getString("node"), o.optString("name", o.getString("node")));
    }

    public boolean sameTarget(ExitChoice other) {
        return other != null && Objects.equals(profile, other.profile) && Objects.equals(node, other.node);
    }

    @Override
    public boolean equals(Object o) {
        if (this == o) return true;
        if (!(o instanceof ExitChoice)) return false;
        ExitChoice other = (ExitChoice) o;
        return Objects.equals(profile, other.profile) && Objects.equals(node, other.node);
    }

    @Override
    public int hashCode() {
        return Objects.hash(profile, node);
    }
}
