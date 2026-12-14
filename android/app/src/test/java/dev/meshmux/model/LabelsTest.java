package dev.meshmux.model;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class LabelsTest {
    @Test
    public void validLabels() {
        assertTrue(Labels.isValid("work"));
        assertTrue(Labels.isValid("work-2"));
        assertTrue(Labels.isValid("a"));
        assertTrue(Labels.isValid("0"));
        assertTrue(Labels.isValid("a".repeat(63)));
    }

    @Test
    public void invalidLabels() {
        assertFalse(Labels.isValid(""));
        assertFalse(Labels.isValid(null));
        assertFalse(Labels.isValid("Work"));
        assertFalse(Labels.isValid("-x"));
        assertFalse(Labels.isValid("x-"));
        assertFalse(Labels.isValid("a.b"));
        assertFalse(Labels.isValid("a_b"));
        assertFalse(Labels.isValid("über"));
        assertFalse(Labels.isValid("a".repeat(64)));
    }

    @Test
    public void fromName() {
        assertEquals("work", Labels.fromName("Work"));
        assertEquals("my-home-lab", Labels.fromName("  My Home   Lab! "));
        assertEquals("pixel-7-pro", Labels.fromName("Pixel 7 Pro"));
        assertEquals("", Labels.fromName("!!!"));
        assertEquals(63, Labels.fromName("x".repeat(100)).length());
        assertTrue(Labels.isValid(Labels.fromName("a" + "-".repeat(70) + "b")));
    }

    @Test
    public void qualifiedExample() {
        assertEquals("<peer>.work.netbird6", Labels.qualifiedExample(Profile.KIND_NETBIRD, "work"));
        assertEquals("<peer>.home.tailscale6", Labels.qualifiedExample(Profile.KIND_TAILSCALE, "home"));
    }
}
