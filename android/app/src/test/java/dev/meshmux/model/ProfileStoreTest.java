package dev.meshmux.model;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.fail;

import java.io.File;
import java.security.SecureRandom;
import java.util.Random;

import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;

public class ProfileStoreTest {
    @Rule
    public TemporaryFolder tmp = new TemporaryFolder();

    private File file() {
        return new File(tmp.getRoot(), "meshmux.json");
    }

    private ProfileStore open() throws Exception {
        return new ProfileStore(file(), new SecureRandom());
    }

    private static Profile netbird(ProfileStore s, String label) {
        Profile p = s.newProfile(Profile.KIND_NETBIRD);
        p.name = label.toUpperCase();
        p.label = label;
        p.hostname = "pixel";
        return p;
    }

    @Test
    public void ulaPrefixIsGeneratedOnceAndKept() throws Exception {
        ProfileStore a = open();
        assertTrue(file().exists());
        String prefix = a.ulaPrefix();
        assertTrue(prefix.startsWith("fd"));
        assertEquals(prefix, open().ulaPrefix());
        // A different random source must not change a stored prefix.
        assertEquals(prefix, new ProfileStore(file(), new Random(1)).ulaPrefix());
    }

    @Test
    public void switchExitNodeAndDecisionsAreKept() throws Exception {
        ProfileStore s = open();
        assertTrue(s.enabled());
        Profile a = netbird(s, "a");
        a.mode = Profile.MODE_ON;
        a.overrides.put("nas.netbird.cloud", Profile.QUALIFIED_DEVICE);
        assertNull("not known yet", a.copy().sso);
        a.account = "alice@example.com";
        a.sso = true;
        s.add(a);
        s.setEnabled(false);
        s.setExitNode(new ExitChoice(a.id, "gw", "Gateway"));
        s.save();

        ProfileStore s2 = open();
        assertFalse(s2.enabled());
        assertFalse("off means off, whatever the modes", s2.anyActive());
        assertEquals(Profile.MODE_ON, s2.find(a.id).mode);
        assertEquals("Gateway", s2.exitNode().name);
        assertEquals("alice@example.com", s2.find(a.id).account);
        assertTrue(s2.find(a.id).sso);
        assertFalse("not the core's business", s2.toCoreJson().contains("alice"));
        assertEquals("qualified", new JSONArray(s2.toCoreJson()).getJSONObject(0).getJSONObject("overrides")
                .getString("nas.netbird.cloud"));
        s2.remove(a.id);
        assertNull("its exit node goes with it", s2.exitNode());
    }

    @Test
    public void keyIsOnlyUsedIfChosen() throws Exception {
        Profile p = new Profile();
        p.id = "x";
        p.setupKey = "KEY";
        assertFalse(p.toCoreJson().toString().contains("KEY"));
        p.useKey = true;
        assertTrue(p.copy().toCoreJson().toString().contains("KEY"));
        JSONObject old = p.toJson();
        old.remove("use_key");
        assertTrue("saved before there was a choice", Profile.fromJson(old).useKey);
        old.put("setup_key", "");
        assertFalse(Profile.fromJson(old).useKey);
    }

    @Test
    public void slotsAreNeverReused() throws Exception {
        ProfileStore s = open();
        Profile a = netbird(s, "a"), b = netbird(s, "b");
        s.add(a);
        s.add(b);
        assertEquals(1, a.slot);
        assertEquals(2, b.slot);
        s.remove(b.id);
        s.save();

        ProfileStore s2 = open();
        Profile c = netbird(s2, "c");
        s2.add(c);
        assertEquals("slot 2 belonged to a deleted profile", 3, c.slot);
    }

    @Test
    public void slotCounterSkipsPastSlotsInUse() throws Exception {
        // A file whose counter is behind (hand-edited or from a bug) must not cause a duplicate.
        JSONObject o = new JSONObject();
        o.put("ula_prefix", "fd00:1:2::");
        o.put("next_slot", 1);
        Profile p = new Profile();
        p.id = "x";
        p.label = "x";
        p.slot = 7;
        o.put("profiles", new JSONArray().put(p.toJson()));
        java.nio.file.Files.write(file().toPath(), o.toString().getBytes());
        assertEquals(8, open().nextSlot());
    }

    @Test
    public void slotsRunOut() throws Exception {
        ProfileStore s = open();
        for (int i = 1; i <= ProfileStore.MAX_SLOT; i++) assertEquals(i, s.allocateSlot());
        try {
            s.allocateSlot();
            fail();
        } catch (IllegalStateException expected) {
        }
    }

    @Test
    public void updateKeepsSlotAndPosition() throws Exception {
        ProfileStore s = open();
        Profile a = netbird(s, "a"), b = netbird(s, "b");
        s.add(a);
        s.add(b);
        Profile edited = a.copy();
        edited.label = "renamed";
        edited.slot = 99; // ignored
        s.update(edited);
        assertEquals("renamed", s.profiles().get(0).label);
        assertEquals(1, s.profiles().get(0).slot);
    }

    @Test
    public void roundTrip() throws Exception {
        ProfileStore s = open();
        Profile a = netbird(s, "work");
        a.mode = Profile.MODE_QUALIFIED;
        a.setupKey = "SETUP";
        a.managementUrl = "https://nb.example:443";
        Profile b = s.newProfile(Profile.KIND_TAILSCALE);
        b.name = "Home";
        b.label = "home";
        b.mode = Profile.MODE_ON;
        b.controlUrl = "https://hs.example";
        b.authKey = "tskey";
        s.add(a);
        s.add(b);
        s.move(1, 0);
        s.save();

        ProfileStore r = open();
        assertEquals(s.ulaPrefix(), r.ulaPrefix());
        assertEquals(3, r.nextSlot());
        assertEquals(2, r.profiles().size());
        Profile rb = r.profiles().get(0), ra = r.profiles().get(1);
        assertEquals(b.id, rb.id);
        assertEquals(Profile.KIND_TAILSCALE, rb.kind);
        assertEquals("Home", rb.name);
        assertEquals("on", rb.mode);
        assertEquals(2, rb.slot);
        assertEquals("https://hs.example", rb.controlUrl);
        assertEquals("tskey", rb.authKey);
        assertEquals(a.id, ra.id);
        assertEquals("qualified", ra.mode);
        assertEquals("SETUP", ra.setupKey);
        assertEquals("https://nb.example:443", ra.managementUrl);
        assertEquals(s.toCoreJson(), r.toCoreJson());
    }

    @Test
    public void coreJsonMatchesTheJniContract() throws Exception {
        ProfileStore s = open();
        Profile a = netbird(s, "work");
        a.mode = Profile.MODE_QUALIFIED;
        a.controlUrl = "ignored for netbird";
        Profile b = s.newProfile(Profile.KIND_TAILSCALE);
        b.label = "home";
        b.mode = Profile.MODE_ON;
        b.hostname = "pixel";
        s.add(a);
        s.add(b);

        JSONArray arr = new JSONArray(s.toCoreJson());
        JSONObject ja = arr.getJSONObject(0);
        assertEquals(a.id, ja.getString("id"));
        assertEquals("netbird", ja.getString("kind"));
        assertEquals("work", ja.getString("label"));
        assertEquals("qualified", ja.getString("mode"));
        assertEquals(1, ja.getInt("slot"));
        JSONObject ba = ja.getJSONObject("backend");
        assertEquals("pixel", ba.getString("hostname"));
        assertEquals("https://api.netbird.io:443", ba.getString("management_url"));
        assertFalse(ba.has("setup_key"));
        assertFalse(ba.has("control_url"));
        assertFalse(ba.has("kind"));
        assertFalse(ba.has("state_dir"));

        JSONObject bb = arr.getJSONObject(1).getJSONObject("backend");
        assertEquals("pixel", bb.getString("hostname"));
        assertEquals(1, bb.length());
    }

    @Test
    public void labelUniquenessIsPerKind() throws Exception {
        ProfileStore s = open();
        Profile a = netbird(s, "work");
        s.add(a);
        assertTrue(s.labelTaken(Profile.KIND_NETBIRD, "work", "other"));
        assertFalse(s.labelTaken(Profile.KIND_NETBIRD, "work", a.id));
        assertFalse(s.labelTaken(Profile.KIND_TAILSCALE, "work", "other"));
    }

    @Test
    public void anyActive() throws Exception {
        ProfileStore s = open();
        Profile a = netbird(s, "a");
        s.add(a);
        assertFalse(s.anyActive());
        a.mode = Profile.MODE_QUALIFIED;
        assertTrue(s.anyActive());
        assertNotNull(s.find(a.id));
        assertTrue(s.remove(a.id));
        assertNull(s.find(a.id));
    }
}
