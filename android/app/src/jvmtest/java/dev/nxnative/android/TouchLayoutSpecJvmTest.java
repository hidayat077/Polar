package dev.nxnative.android;

/** TouchLayoutSpec on the JVM (dm/tools/tests/test_android_touch_layout.py). Prints "ok" or throws. */
public final class TouchLayoutSpecJvmTest {
    private static void check(boolean c, String what) { if (!c) throw new AssertionError(what); }

    public static void main(String[] args) {
        // Button formatting & labels
        check("L+R".equals(TouchLayoutSpec.formatButtonsLabel(TouchLayoutSpec.L | TouchLayoutSpec.R)), "combo label L+R");
        check("A+B".equals(TouchLayoutSpec.formatButtonsLabel(TouchLayoutSpec.A | TouchLayoutSpec.B)), "combo label A+B");
        check("L+R".equals(TouchLayoutSpec.cleanLabel("   ", TouchLayoutSpec.L | TouchLayoutSpec.R)), "blank label auto-formats");
        check("Custom".equals(TouchLayoutSpec.cleanLabel(" Custom ", TouchLayoutSpec.A)), "trimmed label");

        // Visibility guard: cannot hide last visible control
        TouchLayoutSpec.ScreenLayout s = new TouchLayoutSpec.ScreenLayout();
        check(s.visibleCount() == TouchLayoutSpec.BASE_COUNT, "all 15 base visible initially");
        for (int i = 0; i < TouchLayoutSpec.BASE_COUNT - 1; i++) {
            check(s.canHideBase(i), "can hide index " + i);
            s.hidden[i] = true;
        }
        check(s.visibleCount() == 1, "1 left");
        check(!s.canHideBase(TouchLayoutSpec.BASE_COUNT - 1), "cannot hide last remaining control");

        // Extra buttons cap & isolation
        TouchLayoutSpec.ScreenLayout exScr = new TouchLayoutSpec.ScreenLayout();
        for (int i = 0; i < TouchLayoutSpec.MAX_EXTRAS; i++) {
            check(exScr.canAddExtra(), "can add extra " + i);
            exScr.extras.add(new TouchLayoutSpec.ExtraButton(TouchLayoutSpec.L | TouchLayoutSpec.R, TouchLayoutSpec.SHAPE_SHOULDER, "LR" + i, i * 5f, -i * 3f, 1.2f));
        }
        check(!exScr.canAddExtra(), "extras capped at MAX_EXTRAS");

        // Built-in presets use wildcard screen layout and resolve cleanly for any screen key
        TouchLayoutSpec.Profile compact = TouchLayoutSpec.findPreset("preset:compact");
        check(compact != null && compact.scale == 0.9f, "compact preset scale");
        TouchLayoutSpec.ScreenLayout compactScr = compact.screenFor("22x10", false);
        check(compactScr.hidden[8] && compactScr.hidden[14] && !compactScr.hidden[9], "compact hides L3/R3 only");

        // JSON round-trip including escaping, hidden flags, picture placement, and extra combos
        TouchLayoutSpec.Profile p = new TouchLayoutSpec.Profile("tpl:test", "Action \"Pro\" \\ v1\n2");
        p.opacity = 0.75f;
        p.scale = 1.25f;
        p.haptics = false;
        TouchLayoutSpec.ScreenLayout sl = p.screenFor("22x10", true);
        sl.dx[0] = 12.5f;
        sl.dy[0] = -8.25f;
        sl.sc[0] = 1.4f;
        sl.hidden[8] = true;
        sl.placeX = 0.25f;
        sl.placeY = 1.0f;
        sl.extras.add(new TouchLayoutSpec.ExtraButton(TouchLayoutSpec.ZL | TouchLayoutSpec.B, TouchLayoutSpec.SHAPE_SHOULDER, "Dodge+B", 10f, -20f, 1.3f));

        String json = TouchLayoutSpec.toJson(p);
        TouchLayoutSpec.Profile parsed = TouchLayoutSpec.fromJson(json, "game:0100B8E016F76000", "Fallback");
        check(p.name.equals(parsed.name), "escaped name round-trip: " + parsed.name);
        check(Math.abs(parsed.opacity - 0.75f) < 1e-3f && Math.abs(parsed.scale - 1.25f) < 1e-3f && !parsed.haptics, "profile scalars round-trip");
        TouchLayoutSpec.ScreenLayout ps = parsed.screenFor("22x10", false);
        check(Math.abs(ps.dx[0] - 12.5f) < 1e-3f && Math.abs(ps.dy[0] + 8.25f) < 1e-3f && Math.abs(ps.sc[0] - 1.4f) < 1e-3f, "dx/dy/sc round-trip");
        check(ps.hidden[8] && !ps.hidden[9], "hidden flag round-trip");
        check(Math.abs(ps.placeX - 0.25f) < 1e-3f && Math.abs(ps.placeY - 1.0f) < 1e-3f, "picture placement round-trip");
        check(ps.extras.size() == 1 && ps.extras.get(0).buttons == (TouchLayoutSpec.ZL | TouchLayoutSpec.B), "extra combo buttons round-trip");
        check(ps.extras.get(0).shape == TouchLayoutSpec.SHAPE_SHOULDER && "Dodge+B".equals(ps.extras.get(0).label), "extra shape & label");

        // Deep copy isolation
        TouchLayoutSpec.Profile clone = p.copyWith("game:AAAA", "Custom");
        clone.screenFor("22x10", false).hidden[9] = true;
        clone.screenFor("22x10", false).extras.clear();
        check(!p.screenFor("22x10", false).hidden[9] && p.screenFor("22x10", false).extras.size() == 1, "copyWith is deep");

        // Invalid JSON rejected cleanly
        boolean threw = false;
        try { TouchLayoutSpec.fromJson("{broken", "id", "name"); } catch (IllegalArgumentException e) { threw = true; }
        check(threw, "invalid JSON must throw IllegalArgumentException");

        // Degenerate all-hidden JSON heals at least one control
        TouchLayoutSpec.Profile healed = TouchLayoutSpec.fromJson(
                "{\"screens\":{\"22x10\":{\"ctl\":[[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1]]}}}",
                "x", "x");
        check(healed.screenFor("22x10", false).visibleCount() >= 1, "heals all-hidden screen");

        // Touch control grab hit-test radii (Button 1.0x, D-pad 1.3x, Stick 1.4x)
        check(TouchLayoutSpec.hitsControl(TouchLayoutSpec.KIND_BUTTON, 100f, 100f, 25f, 125f, 100f), "button inside 1.0r");
        check(!TouchLayoutSpec.hitsControl(TouchLayoutSpec.KIND_BUTTON, 100f, 100f, 25f, 126f, 100f), "button outside 1.0r");
        check(TouchLayoutSpec.hitsControl(TouchLayoutSpec.KIND_DPAD, 100f, 100f, 50f, 164f, 100f), "dpad inside 1.3r");
        check(!TouchLayoutSpec.hitsControl(TouchLayoutSpec.KIND_DPAD, 100f, 100f, 50f, 166f, 100f), "dpad outside 1.3r");
        check(TouchLayoutSpec.hitsControl(TouchLayoutSpec.KIND_STICK, 100f, 100f, 60f, 183f, 100f), "stick inside 1.4r");
        check(!TouchLayoutSpec.hitsControl(TouchLayoutSpec.KIND_STICK, 100f, 100f, 60f, 185f, 100f), "stick outside 1.4r");
        check(!TouchLayoutSpec.hitsControl(TouchLayoutSpec.KIND_BUTTON, 100f, 100f, 0f, 100f, 100f), "zero radius never hits");

        System.out.println("ok");
    }
}
