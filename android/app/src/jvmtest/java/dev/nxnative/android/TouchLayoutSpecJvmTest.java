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

        // No built-in presets are shipped; wildcard screen layout resolves cleanly for any screen key
        check(TouchLayoutSpec.builtInPresets().isEmpty(), "no built-in presets");
        check(TouchLayoutSpec.findPreset("preset:compact") == null, "removed compact preset");
        TouchLayoutSpec.Profile wild = new TouchLayoutSpec.Profile("tpl:wild", "Wild");
        TouchLayoutSpec.ScreenLayout wildLayout = new TouchLayoutSpec.ScreenLayout();
        wildLayout.hidden[8] = true;   // L3
        wildLayout.hidden[14] = true;  // R3
        wild.screens.put(TouchLayoutSpec.SCREEN_WILDCARD, wildLayout);
        TouchLayoutSpec.ScreenLayout wildScr = wild.screenFor("22x10", false);
        check(wildScr.hidden[8] && wildScr.hidden[14] && !wildScr.hidden[9], "wildcard hides L3/R3 only");

        // JSON round-trip including escaping, hidden flags, picture placement, and extra combos
        TouchLayoutSpec.Profile p = new TouchLayoutSpec.Profile("tpl:test", "Action \"Pro\" \\ v1\n2");
        p.opacity = 0.75f;
        p.scale = 1.25f;
        p.haptics = false;
        p.leftStickMode = TouchLayoutSpec.LSTICK_FLOATING;
        p.autoRunLock = true;
        p.rightStickMode = TouchLayoutSpec.RSTICK_TOUCHPAD;
        p.cameraSens = 1.8f;
        TouchLayoutSpec.ScreenLayout sl = p.screenFor("22x10", true);
        sl.dx[0] = 12.5f;
        sl.dy[0] = -8.25f;
        sl.sc[0] = 1.4f;
        sl.hidden[8] = true;
        sl.placeX = 0.25f;
        sl.placeY = 1.0f;
        sl.extras.add(new TouchLayoutSpec.ExtraButton(TouchLayoutSpec.ZL | TouchLayoutSpec.B, TouchLayoutSpec.SHAPE_SHOULDER, "Dodge+B", 10f, -20f, 1.3f, TouchLayoutSpec.MODE_TOGGLE));
        sl.extras.add(new TouchLayoutSpec.ExtraButton(TouchLayoutSpec.A, TouchLayoutSpec.SHAPE_ROUND, "TurboA", 0f, 0f, 1.0f, TouchLayoutSpec.MODE_TURBO));

        String json = TouchLayoutSpec.toJson(p);
        TouchLayoutSpec.Profile parsed = TouchLayoutSpec.fromJson(json, "game:0100B8E016F76000", "Fallback");
        check(p.name.equals(parsed.name), "escaped name round-trip: " + parsed.name);
        check(Math.abs(parsed.opacity - 0.75f) < 1e-3f && Math.abs(parsed.scale - 1.25f) < 1e-3f && !parsed.haptics, "profile scalars round-trip");
        check(parsed.leftStickMode == TouchLayoutSpec.LSTICK_FLOATING && parsed.autoRunLock, "lstickMode & autoRunLock round-trip");
        check(parsed.rightStickMode == TouchLayoutSpec.RSTICK_TOUCHPAD && Math.abs(parsed.cameraSens - 1.8f) < 1e-3f, "rstickMode & camSens round-trip");
        TouchLayoutSpec.ScreenLayout ps = parsed.screenFor("22x10", false);
        check(Math.abs(ps.dx[0] - 12.5f) < 1e-3f && Math.abs(ps.dy[0] + 8.25f) < 1e-3f && Math.abs(ps.sc[0] - 1.4f) < 1e-3f, "dx/dy/sc round-trip");
        check(ps.hidden[8] && !ps.hidden[9], "hidden flag round-trip");
        check(Math.abs(ps.placeX - 0.25f) < 1e-3f && Math.abs(ps.placeY - 1.0f) < 1e-3f, "picture placement round-trip");
        check(ps.extras.size() == 2 && ps.extras.get(0).buttons == (TouchLayoutSpec.ZL | TouchLayoutSpec.B), "extra combo buttons round-trip");
        check(ps.extras.get(0).shape == TouchLayoutSpec.SHAPE_SHOULDER && "Dodge+B".equals(ps.extras.get(0).label) && ps.extras.get(0).mode == TouchLayoutSpec.MODE_TOGGLE, "extra shape, label & toggle mode");
        check(ps.extras.get(1).mode == TouchLayoutSpec.MODE_TURBO && "TurboA".equals(ps.extras.get(1).label), "extra turbo mode round-trip");

        // Deep copy isolation
        TouchLayoutSpec.Profile clone = p.copyWith("game:AAAA", "Custom");
        clone.screenFor("22x10", false).hidden[9] = true;
        clone.screenFor("22x10", false).extras.clear();
        check(!p.screenFor("22x10", false).hidden[9] && p.screenFor("22x10", false).extras.size() == 2, "copyWith is deep");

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

        // copyWith preserves rightStickMode and cameraSens
        check(clone.rightStickMode == TouchLayoutSpec.RSTICK_TOUCHPAD && Math.abs(clone.cameraSens - 1.8f) < 1e-3f, "copyWith copies rightStickMode/cameraSens");

        // Touchpad camera budget accumulator math
        float[] xy = new float[2], budget = new float[2];
        TouchLayoutSpec.touchpadAddDelta(0.08f, 0.08f, 1.0f, budget);
        check(budget[0] == 0f && budget[1] == 0f, "tiny jitter under 0.15 ignored");
        TouchLayoutSpec.touchpadAddDelta(1.5f, 0f, 1.0f, budget);
        boolean more = TouchLayoutSpec.touchpadStepBudget(budget, xy);
        check(!more && xy[0] >= 0.18f && xy[0] <= 1.0f && Math.abs(xy[1]) < 1e-4f, "gentle drag lifted past deadzone: " + xy[0]);
        TouchLayoutSpec.touchpadStepBudget(budget, xy);
        check(xy[0] == 0f && xy[1] == 0f, "budget empty on next tick");

        // Fast flick queues multiple full-stick ticks, capped at TOUCHPAD_MAX_BUDGET and TOUCHPAD_RELEASE_CAP
        TouchLayoutSpec.touchpadAddDelta(0f, -200f, 5.0f, budget);
        check(Math.abs(budget[1] - TouchLayoutSpec.TOUCHPAD_MAX_BUDGET) < 1e-3f && budget[0] == 0f, "fast swipe up capped at MAX_BUDGET");
        TouchLayoutSpec.touchpadCapBudget(budget, TouchLayoutSpec.TOUCHPAD_RELEASE_CAP);
        check(Math.abs(budget[1] - TouchLayoutSpec.TOUCHPAD_RELEASE_CAP) < 1e-3f, "release cap limits carry-through");
        check(TouchLayoutSpec.touchpadStepBudget(budget, xy) && Math.abs(xy[1] - 1.0f) < 1e-3f, "flick steps at full 1.0 tilt");

        // Direction reversal brakes opposing axis immediately
        TouchLayoutSpec.touchpadAddDelta(0f, 2.0f, 1.0f, budget);
        check(budget[1] < 0f, "reversal brakes previous +Y budget immediately");

        // 500% sensitivity yields larger budget than 50% sensitivity for identical drag
        float[] slowB = new float[2], fastB = new float[2];
        TouchLayoutSpec.touchpadAddDelta(5.0f, 0f, 0.5f, slowB);
        TouchLayoutSpec.touchpadAddDelta(5.0f, 0f, 5.0f, fastB);
        check(fastB[0] > slowB[0] * 4f, "500% sens scales budget cleanly over 50%");

        // Floating stick math & auto-run lock zone
        TouchLayoutSpec.floatingDeltaToStick(3f, 3f, 54f, xy);
        check(xy[0] == 0f && xy[1] == 0f, "floating inner deadzone < 0.1");
        TouchLayoutSpec.floatingDeltaToStick(54f, 0f, 54f, xy);
        check(Math.abs(xy[0] - 1.0f) < 1e-3f && xy[1] == 0f, "floating right clamps to +1");
        TouchLayoutSpec.floatingDeltaToStick(0f, -54f, 54f, xy);
        check(xy[0] == 0f && Math.abs(xy[1] - 1.0f) < 1e-3f, "floating screen up maps to +1 Y");
        check(TouchLayoutSpec.inAutoRunLockZone(0f, -80f, 60f), "straight upward drag hits auto-run lock zone");
        check(!TouchLayoutSpec.inAutoRunLockZone(0f, -60f, 60f), "normal upward tilt does not trigger auto-run lock");
        check(!TouchLayoutSpec.inAutoRunLockZone(45f, -80f, 60f), "wide diagonal drag outside lock X band");
        check(clone.leftStickMode == TouchLayoutSpec.LSTICK_FLOATING && clone.autoRunLock, "copyWith preserves leftStickMode/autoRunLock");

        System.out.println("ok");
    }
}
