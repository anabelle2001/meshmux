package dev.meshmux.model;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Objects;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Ordered exit-node preference list and mode: Disabled, On, or Always On. Immutable. */
public final class ExitPolicy {
    public static final String MODE_DISABLED = "disabled";
    public static final String MODE_ON = "on";
    public static final String MODE_ALWAYS_ON = "always_on";

    public static final ExitPolicy DISABLED = new ExitPolicy(MODE_DISABLED, Collections.emptyList());

    public final String mode;
    public final List<ExitChoice> nodes;

    public ExitPolicy(String mode, List<ExitChoice> nodes) {
        this.mode = normalizeMode(mode);
        List<ExitChoice> dedup = new ArrayList<>();
        if (nodes != null) {
            for (ExitChoice c : nodes) {
                if (c != null && !dedup.contains(c)) dedup.add(c);
            }
        }
        this.nodes = Collections.unmodifiableList(dedup);
    }

    public static String normalizeMode(String m) {
        if (MODE_ON.equals(m) || MODE_ALWAYS_ON.equals(m)) return m;
        return MODE_DISABLED;
    }

    public boolean isDisabled() {
        return MODE_DISABLED.equals(mode);
    }

    public boolean isOn() {
        return MODE_ON.equals(mode);
    }

    public boolean isAlwaysOn() {
        return MODE_ALWAYS_ON.equals(mode);
    }

    public ExitPolicy withMode(String newMode) {
        return new ExitPolicy(newMode, nodes);
    }

    public ExitPolicy withNodes(List<ExitChoice> newNodes) {
        return new ExitPolicy(mode, newNodes);
    }

    /** Moves {@code choice} to the top of {@link #nodes} (adding it if absent). */
    public ExitPolicy promoteToTop(ExitChoice choice) {
        List<ExitChoice> next = new ArrayList<>();
        next.add(choice);
        for (ExitChoice c : nodes) {
            if (!c.sameTarget(choice)) next.add(c);
        }
        return new ExitPolicy(mode, next);
    }

    /** Removes {@code choice} from {@link #nodes}. */
    public ExitPolicy removeNode(ExitChoice choice) {
        List<ExitChoice> next = new ArrayList<>();
        for (ExitChoice c : nodes) {
            if (!c.sameTarget(choice)) next.add(c);
        }
        return new ExitPolicy(mode, next);
    }

    /** Removes all exit nodes belonging to {@code profileId}. */
    public ExitPolicy removeProfile(String profileId) {
        List<ExitChoice> next = new ArrayList<>();
        for (ExitChoice c : nodes) {
            if (!Objects.equals(c.profile, profileId)) next.add(c);
        }
        return new ExitPolicy(mode, next);
    }

    public JSONObject toJson() throws JSONException {
        JSONObject o = new JSONObject();
        o.put("mode", mode);
        JSONArray a = new JSONArray();
        for (ExitChoice c : nodes) a.put(c.toJson());
        o.put("nodes", a);
        return o;
    }

    public JSONObject toCoreJson() throws JSONException {
        JSONObject o = new JSONObject();
        o.put("mode", mode);
        JSONArray a = new JSONArray();
        for (ExitChoice c : nodes) a.put(c.toCoreJson());
        o.put("nodes", a);
        return o;
    }

    public static ExitPolicy fromJson(JSONObject o) throws JSONException {
        if (o == null) return DISABLED;
        String mode = o.optString("mode", MODE_DISABLED);
        List<ExitChoice> list = new ArrayList<>();
        JSONArray a = o.optJSONArray("nodes");
        if (a != null) {
            for (int i = 0; i < a.length(); i++) list.add(ExitChoice.fromJson(a.getJSONObject(i)));
        }
        return new ExitPolicy(mode, list);
    }

    @Override
    public boolean equals(Object o) {
        if (this == o) return true;
        if (!(o instanceof ExitPolicy)) return false;
        ExitPolicy other = (ExitPolicy) o;
        return Objects.equals(mode, other.mode) && Objects.equals(nodes, other.nodes);
    }

    @Override
    public int hashCode() {
        return Objects.hash(mode, nodes);
    }
}
