package dev.meshmux.model;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Random;
import java.util.UUID;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Profiles, the slot counter and the install's ULA prefix, kept in one JSON file. The list order
 * is the priority order handed to the core. Not thread-safe; callers synchronize.
 */
public final class ProfileStore {
    public static final int MAX_SLOT = 65535;

    private final File file;
    private final Random random;
    private String ulaPrefix;
    private int nextSlot = 1;
    private final List<Profile> profiles = new ArrayList<>();
    private boolean enabled = true;
    private ExitPolicy exitPolicy = ExitPolicy.DISABLED;

    /** Loads {@code file} if it exists. A new store gets a fresh ULA prefix, saved immediately. */
    public ProfileStore(File file, Random random) throws IOException {
        this.file = file;
        this.random = random;
        if (file.exists()) {
            try {
                fromJson(new JSONObject(new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8)));
            } catch (JSONException e) {
                throw new IOException("corrupt " + file + ": " + e.getMessage(), e);
            }
        }
        if (ulaPrefix == null) {
            ulaPrefix = UlaPrefix.generate(random);
            save();
        }
    }

    public String ulaPrefix() {
        return ulaPrefix;
    }

    public int nextSlot() {
        return nextSlot;
    }

    /** The main switch. Off disconnects everything but keeps every profile's mode. */
    public boolean enabled() {
        return enabled;
    }

    public void setEnabled(boolean enabled) {
        this.enabled = enabled;
    }

    /** Ordered exit-node policy. */
    public ExitPolicy exitPolicy() {
        return exitPolicy;
    }

    public void setExitPolicy(ExitPolicy policy) {
        exitPolicy = policy == null ? ExitPolicy.DISABLED : policy;
    }

    /** First enabled exit node when not disabled, or null. */
    public ExitChoice exitNode() {
        return exitPolicy.isDisabled() || exitPolicy.nodes.isEmpty() ? null : exitPolicy.nodes.get(0);
    }

    public void setExitNode(ExitChoice choice) {
        exitPolicy = choice == null
                ? exitPolicy.withMode(ExitPolicy.MODE_DISABLED)
                : exitPolicy.promoteToTop(choice).withMode(
                        exitPolicy.isDisabled() ? ExitPolicy.MODE_ALWAYS_ON : exitPolicy.mode);
    }

    public List<Profile> profiles() {
        return Collections.unmodifiableList(profiles);
    }

    public Profile find(String id) {
        for (Profile p : profiles) if (p.id.equals(id)) return p;
        return null;
    }

    /** A new, unsaved profile with a fresh id. Its slot is assigned by {@link #add}. */
    public Profile newProfile(String kind) {
        Profile p = new Profile();
        p.id = UUID.randomUUID().toString();
        p.kind = kind;
        return p;
    }

    /** Hands out the next slot. Slots are never reused, even after the profile is deleted. */
    public int allocateSlot() {
        if (nextSlot > MAX_SLOT) throw new IllegalStateException("all 65535 slots have been used");
        return nextSlot++;
    }

    /** Appends a profile (lowest priority), assigning its slot. */
    public void add(Profile p) {
        if (find(p.id) != null) throw new IllegalArgumentException("duplicate id " + p.id);
        p.slot = allocateSlot();
        profiles.add(p);
    }

    /** Replaces the stored profile with the same id, keeping its slot and position. */
    public void update(Profile p) {
        for (int i = 0; i < profiles.size(); i++) {
            if (profiles.get(i).id.equals(p.id)) {
                p.slot = profiles.get(i).slot;
                profiles.set(i, p);
                return;
            }
        }
        throw new IllegalArgumentException("no profile " + p.id);
    }

    public boolean remove(String id) {
        exitPolicy = exitPolicy.removeProfile(id);
        return profiles.removeIf(p -> p.id.equals(id));
    }

    /** Moves a profile from one position to another (both in the current list). */
    public void move(int from, int to) {
        if (from == to) return;
        Profile p = profiles.remove(from);
        profiles.add(to, p);
    }

    /** True if another profile of the same kind already uses this label. */
    public boolean labelTaken(String kind, String label, String exceptId) {
        for (Profile p : profiles) {
            if (p.kind.equals(kind) && p.label.equals(label) && !p.id.equals(exceptId)) return true;
        }
        return false;
    }

    /** Whether there is anything to connect. */
    public boolean anyActive() {
        if (!enabled) return false;
        for (Profile p : profiles) if (!Profile.MODE_OFF.equals(p.mode)) return true;
        return false;
    }

    /** The JSON array for MeshMux.setProfiles. */
    public String toCoreJson() {
        try {
            JSONArray a = new JSONArray();
            for (Profile p : profiles) a.put(p.toCoreJson());
            return a.toString();
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }

    public JSONObject toJson() throws JSONException {
        JSONObject o = new JSONObject();
        o.put("version", 1);
        o.put("ula_prefix", ulaPrefix);
        o.put("next_slot", nextSlot);
        o.put("enabled", enabled);
        o.put("exit_policy", exitPolicy.toJson());
        JSONArray a = new JSONArray();
        for (Profile p : profiles) a.put(p.toJson());
        o.put("profiles", a);
        return o;
    }

    private void fromJson(JSONObject o) throws JSONException {
        ulaPrefix = o.has("ula_prefix") ? o.getString("ula_prefix") : null;
        nextSlot = o.optInt("next_slot", 1);
        enabled = o.optBoolean("enabled", true);
        if (o.has("exit_policy") && !o.isNull("exit_policy")) {
            exitPolicy = ExitPolicy.fromJson(o.getJSONObject("exit_policy"));
        } else if (o.has("exit_node") && !o.isNull("exit_node")) {
            ExitChoice legacy = ExitChoice.fromJson(o.getJSONObject("exit_node"));
            exitPolicy = new ExitPolicy(ExitPolicy.MODE_ALWAYS_ON, Collections.singletonList(legacy));
        } else {
            exitPolicy = ExitPolicy.DISABLED;
        }
        profiles.clear();
        JSONArray a = o.optJSONArray("profiles");
        if (a != null) {
            for (int i = 0; i < a.length(); i++) profiles.add(Profile.fromJson(a.getJSONObject(i)));
        }
        // Defensive: never hand out a slot that is already in use.
        for (Profile p : profiles) if (p.slot >= nextSlot) nextSlot = p.slot + 1;
    }

    /** Writes the file atomically (temp file + rename). */
    public void save() throws IOException {
        String text;
        try {
            text = toJson().toString(2);
        } catch (JSONException e) {
            throw new IOException(e);
        }
        File dir = file.getAbsoluteFile().getParentFile();
        if (dir != null && !dir.exists() && !dir.mkdirs()) throw new IOException("cannot create " + dir);
        File tmp = new File(file.getPath() + ".tmp");
        try (FileOutputStream out = new FileOutputStream(tmp)) {
            out.write(text.getBytes(StandardCharsets.UTF_8));
            out.getFD().sync();
        }
        if (!tmp.renameTo(file)) throw new IOException("cannot replace " + file);
    }
}
