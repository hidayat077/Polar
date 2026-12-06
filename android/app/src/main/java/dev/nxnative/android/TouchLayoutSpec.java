package dev.nxnative.android;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Pure model, built-in presets, visibility helpers and JSON codec for per-game and template on-screen controller layouts.
 * Zero Android dependencies so TouchLayoutSpecJvmTest runs directly under plain javac / java.
 */
final class TouchLayoutSpec {
    private TouchLayoutSpec() {}

    // DM_BTN_* bitmask values (dm/host/dm_input.h, nn::hid::NpadButton order)
    static final long A = 1L << 0, B = 1L << 1, X = 1L << 2, Y = 1L << 3,
            LS = 1L << 4, RS = 1L << 5, L = 1L << 6, R = 1L << 7,
            ZL = 1L << 8, ZR = 1L << 9, PLUS = 1L << 10, MINUS = 1L << 11,
            LEFT = 1L << 12, UP = 1L << 13, RIGHT = 1L << 14, DOWN = 1L << 15;
    static final long ALL_BUTTONS_MASK = (1L << 16) - 1L;

    static final int KIND_BUTTON = 0, KIND_STICK = 1, KIND_DPAD = 2;
    static final int SHAPE_ROUND = 0, SHAPE_SHOULDER = 1;
    static final int BASE_COUNT = 15, MAX_CONTROLS = 24, MAX_EXTRAS = MAX_CONTROLS - BASE_COUNT;

    static final String ID_DEFAULT = "default";
    static final String PREFIX_GAME = "game:";
    static final String PREFIX_TEMPLATE = "tpl:";
    static final String PREFIX_PRESET = "preset:";
    static final String SCREEN_WILDCARD = "*";

    static final String[] BASE_NAMES = {
            "\u2212", "L", "ZL", "ZR", "R", "+",
            "L stick", "D-pad", "L3",
            "A", "B", "X", "Y", "R stick", "R3"
    };

    static final long[] BTN_BITS = {
            A, B, X, Y, L, R, ZL, ZR, LS, RS, PLUS, MINUS, LEFT, UP, RIGHT, DOWN
    };
    static final String[] BTN_NAMES = {
            "A", "B", "X", "Y", "L", "R", "ZL", "ZR", "L3", "R3", "+", "\u2212", "D-Left", "D-Up", "D-Right", "D-Down"
    };

    static final int MODE_NORMAL = 0, MODE_TOGGLE = 1, MODE_TURBO = 2;
    static final String[] EXTRA_MODE_NAMES = {"Normal", "Toggle (Hold)", "Turbo"};

    static final int LSTICK_STANDARD = 0, LSTICK_FLOATING = 1;
    static final String[] LSTICK_MODE_NAMES = {"Standard stick", "Floating stick"};
    static final String[] LSTICK_SHORT_NAMES = {"Stick", "Floating"};

    static final int RSTICK_STANDARD = 0, RSTICK_TOUCHPAD = 1, RSTICK_FLOATING = 2;
    static final String[] RSTICK_MODE_NAMES = {"Standard stick", "Touchpad camera", "Floating stick"};
    static final String[] RSTICK_SHORT_NAMES = {"Stick", "Touchpad", "Floating"};
    static final float MIN_CAMERA_SENS = 0.3f, MAX_CAMERA_SENS = 5.0f, DEFAULT_CAMERA_SENS = 1.0f;
    static final float TOUCHPAD_BASE_GAIN = 0.28f;
    static final float TOUCHPAD_MAX_BUDGET = 14.0f;
    static final float TOUCHPAD_RELEASE_CAP = 10.0f;

    static final float MIN_OPACITY = 0.1f, MAX_OPACITY = 1.0f, DEFAULT_OPACITY = 0.6f;
    static final float MIN_SCALE = 0.6f, MAX_SCALE = 1.5f, DEFAULT_SCALE = 1.0f;
    static final float MIN_CTL_SCALE = 0.5f, MAX_CTL_SCALE = 2.0f;

    /** One user-added extra / combo button in group index [BASE_COUNT .. MAX_CONTROLS - 1]. */
    static final class ExtraButton {
        long buttons;
        int shape;
        int mode = MODE_NORMAL;
        String label;
        float dx, dy, sc = 1f;

        ExtraButton() {}

        ExtraButton(long buttons, int shape, String label, float dx, float dy, float sc) {
            this(buttons, shape, label, dx, dy, sc, MODE_NORMAL);
        }

        ExtraButton(long buttons, int shape, String label, float dx, float dy, float sc, int mode) {
            this.buttons = clampButtons(buttons);
            this.shape = shape == SHAPE_SHOULDER ? SHAPE_SHOULDER : SHAPE_ROUND;
            this.label = cleanLabel(label, this.buttons);
            this.dx = finite(dx, 0f);
            this.dy = finite(dy, 0f);
            this.sc = clampCtlScale(sc);
            this.mode = clampExtraMode(mode);
        }

        ExtraButton copy() {
            return new ExtraButton(buttons, shape, label, dx, dy, sc, mode);
        }
    }

    /** Per-screen-shape overrides: per-control offsets/scales/visibility, picture placement, and extra buttons. */
    static final class ScreenLayout {
        final float[] dx = new float[BASE_COUNT];
        final float[] dy = new float[BASE_COUNT];
        final float[] sc = new float[BASE_COUNT];
        final boolean[] hidden = new boolean[BASE_COUNT];
        float placeX = 0.5f;
        float placeY = Float.NaN;   // NaN = let the view choose defY()
        final List<ExtraButton> extras = new ArrayList<>();

        ScreenLayout() {
            Arrays.fill(sc, 1f);
        }

        ScreenLayout copy() {
            ScreenLayout o = new ScreenLayout();
            System.arraycopy(dx, 0, o.dx, 0, BASE_COUNT);
            System.arraycopy(dy, 0, o.dy, 0, BASE_COUNT);
            System.arraycopy(sc, 0, o.sc, 0, BASE_COUNT);
            System.arraycopy(hidden, 0, o.hidden, 0, BASE_COUNT);
            o.placeX = placeX;
            o.placeY = placeY;
            for (ExtraButton eb : extras) o.extras.add(eb.copy());
            return o;
        }

        boolean isCustomized(float defPlaceY) {
            for (int i = 0; i < BASE_COUNT; i++) {
                if (dx[i] != 0f || dy[i] != 0f || sc[i] != 1f || hidden[i]) return true;
            }
            if (!extras.isEmpty()) return true;
            if (placeX != 0.5f) return true;
            return !Float.isNaN(placeY) && Math.abs(placeY - defPlaceY) > 0.001f;
        }

        int visibleCount() {
            int n = extras.size();
            for (int i = 0; i < BASE_COUNT; i++) if (!hidden[i]) n++;
            return n;
        }

        boolean canHideBase(int idx) {
            return idx >= 0 && idx < BASE_COUNT && !hidden[idx] && visibleCount() > 1;
        }

        boolean canAddExtra() {
            return extras.size() < MAX_EXTRAS && visibleCount() < MAX_CONTROLS;
        }

        void reset(float defPlaceY) {
            Arrays.fill(dx, 0f);
            Arrays.fill(dy, 0f);
            Arrays.fill(sc, 1f);
            Arrays.fill(hidden, false);
            placeX = 0.5f;
            placeY = defPlaceY;
            extras.clear();
        }
    }

    /** Full controller profile: global parameters + screen-keyed layouts. */
    static final class Profile {
        String id;
        String name;
        float opacity = DEFAULT_OPACITY;
        float scale = DEFAULT_SCALE;
        boolean haptics = true;
        int leftStickMode = LSTICK_STANDARD;
        boolean autoRunLock = false;
        int rightStickMode = RSTICK_STANDARD;
        float cameraSens = DEFAULT_CAMERA_SENS;
        final Map<String, ScreenLayout> screens = new LinkedHashMap<>();

        Profile(String id, String name) {
            this.id = id;
            this.name = name == null ? "" : name;
        }

        Profile copyWith(String newId, String newName) {
            Profile p = new Profile(newId, newName);
            p.opacity = opacity;
            p.scale = scale;
            p.haptics = haptics;
            p.leftStickMode = leftStickMode;
            p.autoRunLock = autoRunLock;
            p.rightStickMode = rightStickMode;
            p.cameraSens = cameraSens;
            for (Map.Entry<String, ScreenLayout> e : screens.entrySet()) {
                p.screens.put(e.getKey(), e.getValue().copy());
            }
            return p;
        }

        ScreenLayout screenFor(String screenKey, boolean create) {
            ScreenLayout exact = screens.get(screenKey);
            if (exact != null) return exact;
            if (!create) {
                ScreenLayout wild = screens.get(SCREEN_WILDCARD);
                return wild != null ? wild.copy() : new ScreenLayout();
            }
            ScreenLayout wild = screens.get(SCREEN_WILDCARD);
            ScreenLayout fresh = wild != null ? wild.copy() : new ScreenLayout();
            screens.put(screenKey, fresh);
            return fresh;
        }
    }

    static float clampOpacity(float v) { return Math.max(MIN_OPACITY, Math.min(MAX_OPACITY, finite(v, DEFAULT_OPACITY))); }
    static float clampScale(float v) { return Math.max(MIN_SCALE, Math.min(MAX_SCALE, finite(v, DEFAULT_SCALE))); }
    static float clampCtlScale(float v) { return Math.max(MIN_CTL_SCALE, Math.min(MAX_CTL_SCALE, finite(v, 1f))); }
    static float clampCameraSens(float v) { return Math.max(MIN_CAMERA_SENS, Math.min(MAX_CAMERA_SENS, finite(v, DEFAULT_CAMERA_SENS))); }
    static int clampExtraMode(int m) { return m >= MODE_NORMAL && m <= MODE_TURBO ? m : MODE_NORMAL; }
    static int clampLeftStickMode(int m) { return m == LSTICK_FLOATING ? LSTICK_FLOATING : LSTICK_STANDARD; }
    static int clampRightStickMode(int m) { return m >= RSTICK_STANDARD && m <= RSTICK_FLOATING ? m : RSTICK_STANDARD; }
    static float clampUnit(float v, float fallback) { return Math.max(0f, Math.min(1f, finite(v, fallback))); }
    static long clampButtons(long b) { long m = b & ALL_BUTTONS_MASK; return m != 0 ? m : A; }
    private static float finite(float v, float fallback) { return Float.isNaN(v) || Float.isInfinite(v) ? fallback : v; }

    static String formatButtonsLabel(long buttons) {
        long m = buttons & ALL_BUTTONS_MASK;
        if (m == 0) return "?";
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < BTN_BITS.length; i++) {
            if ((m & BTN_BITS[i]) != 0) {
                if (sb.length() > 0) sb.append('+');
                sb.append(BTN_NAMES[i]);
            }
        }
        return sb.toString();
    }

    static String cleanLabel(String label, long buttons) {
        String s = label == null ? "" : label.trim();
        if (s.isEmpty()) return formatButtonsLabel(buttons);
        return s.length() > 14 ? s.substring(0, 14) : s;
    }

    /** Matches dm/host/android/input_map.c hit() grab factors (STICK 1.4x, DPAD 1.3x, BUTTON 1.0x). */
    static boolean hitsControl(int kind, float cx, float cy, float r, float x, float y) {
        if (r <= 0f) return false;
        float grab = kind == KIND_STICK ? 1.4f : kind == KIND_DPAD ? 1.3f : 1.0f;
        float dx = x - cx, dy = y - cy, lim = r * grab;
        return dx * dx + dy * dy <= lim * lim;
    }

    /** Accumulates swipe delta (in 1/135-inch layout units) into a turn budget (in 16ms full-stick ticks), braking immediately on axis reversal. */
    static void touchpadAddDelta(float dxUnits, float dyUnits, float sens, float[] budgetXY) {
        if (Math.hypot(dxUnits, dyUnits) < 0.15f) return;
        float g = TOUCHPAD_BASE_GAIN * clampCameraSens(sens);
        float addX = dxUnits * g, addY = -dyUnits * g;   // screen y down -> stick y up
        if ((addX > 0f && budgetXY[0] < 0f) || (addX < 0f && budgetXY[0] > 0f)) budgetXY[0] = 0f;
        if ((addY > 0f && budgetXY[1] < 0f) || (addY < 0f && budgetXY[1] > 0f)) budgetXY[1] = 0f;
        budgetXY[0] += addX;
        budgetXY[1] += addY;
        touchpadCapBudget(budgetXY, TOUCHPAD_MAX_BUDGET);
    }

    static void touchpadCapBudget(float[] budgetXY, float cap) {
        float m = (float) Math.hypot(budgetXY[0], budgetXY[1]);
        if (m > cap && cap > 0f) {
            float k = cap / m;
            budgetXY[0] *= k;
            budgetXY[1] *= k;
        }
    }

    /** Consumes up to 1.0 tick from budgetXY, outputting Switch stick deflection in outXY and returning true if more budget remains. */
    static boolean touchpadStepBudget(float[] budgetXY, float[] outXY) {
        float mag = (float) Math.hypot(budgetXY[0], budgetXY[1]);
        if (mag < 0.02f) {
            budgetXY[0] = 0f; budgetXY[1] = 0f;
            outXY[0] = 0f; outXY[1] = 0f;
            return false;
        }
        float take = Math.min(1f, mag);
        float outMag = take >= 1f ? 1f : Math.min(1f, 0.18f + 0.82f * take);
        outXY[0] = (budgetXY[0] / mag) * outMag;
        outXY[1] = (budgetXY[1] / mag) * outMag;
        float rem = Math.max(0f, mag - take);
        budgetXY[0] = (budgetXY[0] / mag) * rem;
        budgetXY[1] = (budgetXY[1] / mag) * rem;
        return rem >= 0.02f;
    }

    /** Converts offset from a floating stick anchor (in layout units) into [-1..1] (y up) matching input_map.c STICK_FULL/DEAD. */
    static void floatingDeltaToStick(float dxUnits, float dyUnits, float radiusUnits, float[] outXY) {
        if (radiusUnits <= 0f) { outXY[0] = 0f; outXY[1] = 0f; return; }
        float full = radiusUnits * 0.8f;
        float sx = dxUnits / full, sy = -dyUnits / full;
        float m = (float) Math.hypot(sx, sy);
        if (m < 0.1f) { outXY[0] = 0f; outXY[1] = 0f; return; }
        if (m > 1f) { sx /= m; sy /= m; }
        outXY[0] = sx;
        outXY[1] = sy;
    }

    /** True when the left stick finger is dragged straight up past the outer lock target threshold. */
    static boolean inAutoRunLockZone(float dxUnits, float dyUnits, float radiusUnits) {
        return radiusUnits > 0f && -dyUnits >= radiusUnits * 1.25f && Math.abs(dxUnits) <= radiusUnits * 0.55f;
    }

    static String gameProfileId(String titleId) { return PREFIX_GAME + normTitle(titleId); }
    static String templateProfileId(String slug) { return PREFIX_TEMPLATE + slug; }
    static boolean isPreset(String ref) { return ref != null && ref.startsWith(PREFIX_PRESET); }
    static boolean isTemplate(String ref) { return ref != null && ref.startsWith(PREFIX_TEMPLATE); }
    static boolean isCustom(String ref) { return "custom".equals(ref) || (ref != null && ref.startsWith(PREFIX_GAME)); }
    static String normTitle(String titleId) { return titleId == null ? "" : titleId.trim().toUpperCase(Locale.ROOT); }

    /** Built-in presets using wildcard screen layout so they work on any aspect ratio / foldable screen. */
    static List<Profile> builtInPresets() {
        List<Profile> out = new ArrayList<>();

        Profile compact = new Profile(PREFIX_PRESET + "compact", "Compact (no L3/R3)");
        compact.scale = 0.9f;
        ScreenLayout cl = new ScreenLayout();
        cl.hidden[8] = true;   // L3
        cl.hidden[14] = true;  // R3
        compact.screens.put(SCREEN_WILDCARD, cl);
        out.add(compact);

        Profile action = new Profile(PREFIX_PRESET + "action", "Action (large triggers)");
        action.scale = 1.05f;
        ScreenLayout al = new ScreenLayout();
        al.sc[1] = 1.25f; al.sc[2] = 1.25f; al.sc[3] = 1.25f; al.sc[4] = 1.25f;   // L, ZL, ZR, R
        al.sc[9] = 1.15f; al.sc[10] = 1.15f; al.sc[11] = 1.15f; al.sc[12] = 1.15f; // A, B, X, Y
        action.screens.put(SCREEN_WILDCARD, al);
        out.add(action);

        Profile rpg = new Profile(PREFIX_PRESET + "rpg", "RPG (no R stick / clicks)");
        rpg.opacity = 0.55f;
        ScreenLayout rl = new ScreenLayout();
        rl.hidden[8] = true;   // L3
        rl.hidden[13] = true;  // R stick
        rl.hidden[14] = true;  // R3
        rpg.screens.put(SCREEN_WILDCARD, rl);
        out.add(rpg);

        return out;
    }

    static Profile findPreset(String id) {
        if (id == null) return null;
        for (Profile p : builtInPresets()) if (p.id.equals(id)) return p;
        return null;
    }

    // ---- Portable JSON codec (no org.json dependency) ----
    static String toJson(Profile p) {
        StringBuilder sb = new StringBuilder(512);
        sb.append("{\"v\":1,\"name\":");
        appendJsonStr(sb, p.name);
        sb.append(",\"opacity\":").append(fmtFloat(p.opacity));
        sb.append(",\"scale\":").append(fmtFloat(p.scale));
        sb.append(",\"haptics\":").append(p.haptics);
        if (p.leftStickMode != LSTICK_STANDARD) sb.append(",\"lstickMode\":").append(p.leftStickMode);
        if (p.autoRunLock) sb.append(",\"autoRun\":true");
        if (p.rightStickMode != RSTICK_STANDARD) sb.append(",\"rstickMode\":").append(p.rightStickMode);
        if (Math.abs(p.cameraSens - DEFAULT_CAMERA_SENS) > 1e-3f) sb.append(",\"camSens\":").append(fmtFloat(p.cameraSens));
        sb.append(",\"screens\":{");
        boolean firstScr = true;
        for (Map.Entry<String, ScreenLayout> e : p.screens.entrySet()) {
            if (!firstScr) sb.append(',');
            firstScr = false;
            appendJsonStr(sb, e.getKey());
            sb.append(':');
            appendScreenJson(sb, e.getValue());
        }
        sb.append("}}");
        return sb.toString();
    }

    private static void appendScreenJson(StringBuilder sb, ScreenLayout s) {
        sb.append("{\"px\":").append(fmtFloat(s.placeX));
        if (!Float.isNaN(s.placeY)) sb.append(",\"py\":").append(fmtFloat(s.placeY));
        sb.append(",\"ctl\":[");
        for (int i = 0; i < BASE_COUNT; i++) {
            if (i > 0) sb.append(',');
            sb.append('[').append(fmtFloat(s.dx[i])).append(',').append(fmtFloat(s.dy[i]))
                    .append(',').append(fmtFloat(s.sc[i])).append(',').append(s.hidden[i] ? 1 : 0).append(']');
        }
        sb.append("],\"extras\":[");
        for (int i = 0; i < s.extras.size(); i++) {
            ExtraButton b = s.extras.get(i);
            if (i > 0) sb.append(',');
            sb.append("{\"b\":").append(b.buttons)
                    .append(",\"sh\":").append(b.shape)
                    .append(",\"lb\":");
            appendJsonStr(sb, b.label);
            sb.append(",\"dx\":").append(fmtFloat(b.dx))
                    .append(",\"dy\":").append(fmtFloat(b.dy))
                    .append(",\"sc\":").append(fmtFloat(b.sc));
            if (b.mode != MODE_NORMAL) sb.append(",\"md\":").append(b.mode);
            sb.append('}');
        }
        sb.append("]}");
    }

    static Profile fromJson(String json, String assignId, String fallbackName) {
        if (json == null || json.trim().isEmpty()) throw new IllegalArgumentException("Empty layout JSON");
        Object rootObj = new JsonParser(json).parse();
        if (!(rootObj instanceof Map<?, ?>)) throw new IllegalArgumentException("Layout JSON must be an object");
        @SuppressWarnings("unchecked")
        Map<String, Object> m = (Map<String, Object>) rootObj;
        String name = strVal(m.get("name"), fallbackName);
        if (name.isEmpty()) name = fallbackName;
        Profile p = new Profile(assignId, name);
        p.opacity = clampOpacity(numVal(m.get("opacity"), DEFAULT_OPACITY));
        p.scale = clampScale(numVal(m.get("scale"), DEFAULT_SCALE));
        p.haptics = boolVal(m.get("haptics"), true);
        p.leftStickMode = clampLeftStickMode((int) longVal(m.get("lstickMode"), LSTICK_STANDARD));
        p.autoRunLock = boolVal(m.get("autoRun"), false);
        p.rightStickMode = clampRightStickMode((int) longVal(m.get("rstickMode"), RSTICK_STANDARD));
        p.cameraSens = clampCameraSens(numVal(m.get("camSens"), DEFAULT_CAMERA_SENS));
        Object scrObj = m.get("screens");
        if (scrObj instanceof Map<?, ?>) {
            @SuppressWarnings("unchecked")
            Map<String, Object> sm = (Map<String, Object>) scrObj;
            for (Map.Entry<String, Object> e : sm.entrySet()) {
                if (e.getKey() == null || e.getKey().isEmpty() || !(e.getValue() instanceof Map<?, ?>)) continue;
                @SuppressWarnings("unchecked")
                ScreenLayout sl = screenFromMap((Map<String, Object>) e.getValue());
                p.screens.put(e.getKey(), sl);
            }
        }
        return p;
    }

    private static ScreenLayout screenFromMap(Map<String, Object> m) {
        ScreenLayout s = new ScreenLayout();
        s.placeX = clampUnit(numVal(m.get("px"), 0.5f), 0.5f);
        Object py = m.get("py");
        s.placeY = py == null ? Float.NaN : clampUnit(numVal(py, 0.5f), 0.5f);
        Object ctlObj = m.get("ctl");
        if (ctlObj instanceof List<?>) {
            List<?> rows = (List<?>) ctlObj;
            int lim = Math.min(BASE_COUNT, rows.size());
            for (int i = 0; i < lim; i++) {
                Object rowObj = rows.get(i);
                if (!(rowObj instanceof List<?>)) continue;
                List<?> r = (List<?>) rowObj;
                if (r.size() >= 1) s.dx[i] = finite(numVal(r.get(0), 0f), 0f);
                if (r.size() >= 2) s.dy[i] = finite(numVal(r.get(1), 0f), 0f);
                if (r.size() >= 3) s.sc[i] = clampCtlScale(numVal(r.get(2), 1f));
                if (r.size() >= 4) s.hidden[i] = boolIntVal(r.get(3), false);
            }
        }
        Object exObj = m.get("extras");
        if (exObj instanceof List<?>) {
            for (Object eo : (List<?>) exObj) {
                if (!s.canAddExtra()) break;
                if (!(eo instanceof Map<?, ?>)) continue;
                @SuppressWarnings("unchecked")
                Map<String, Object> em = (Map<String, Object>) eo;
                long b = longVal(em.get("b"), A);
                int sh = (int) longVal(em.get("sh"), SHAPE_ROUND);
                String lb = strVal(em.get("lb"), "");
                float dx = finite(numVal(em.get("dx"), 0f), 0f);
                float dy = finite(numVal(em.get("dy"), 0f), 0f);
                float sc = clampCtlScale(numVal(em.get("sc"), 1f));
                int md = clampExtraMode((int) longVal(em.get("md"), MODE_NORMAL));
                s.extras.add(new ExtraButton(b, sh, lb, dx, dy, sc, md));
            }
        }
        // Guarantee at least one visible control so host never rejects layout size 0 and falls back to C defaults.
        if (s.visibleCount() == 0) s.hidden[9] = false; // show A button
        return s;
    }

    private static String fmtFloat(float v) {
        if (Math.abs(v - Math.round(v)) < 1e-4f) return Integer.toString(Math.round(v));
        String s = String.format(Locale.ROOT, "%.3f", v);
        int dot = s.indexOf('.');
        if (dot >= 0) {
            int end = s.length();
            while (end > dot + 1 && s.charAt(end - 1) == '0') end--;
            if (end == dot + 1) end--;
            s = s.substring(0, end);
        }
        return s;
    }

    private static void appendJsonStr(StringBuilder sb, String s) {
        sb.append('"');
        if (s != null) {
            for (int i = 0; i < s.length(); i++) {
                char c = s.charAt(i);
                switch (c) {
                    case '"': sb.append("\\\""); break;
                    case '\\': sb.append("\\\\"); break;
                    case '\b': sb.append("\\b"); break;
                    case '\f': sb.append("\\f"); break;
                    case '\n': sb.append("\\n"); break;
                    case '\r': sb.append("\\r"); break;
                    case '\t': sb.append("\\t"); break;
                    default:
                        if (c < 0x20) sb.append(String.format(Locale.ROOT, "\\u%04x", (int) c));
                        else sb.append(c);
                }
            }
        }
        sb.append('"');
    }

    private static String strVal(Object o, String def) { return o instanceof String ? (String) o : def; }
    private static boolean boolVal(Object o, boolean def) { return o instanceof Boolean ? (Boolean) o : def; }
    private static boolean boolIntVal(Object o, boolean def) {
        if (o instanceof Boolean) return (Boolean) o;
        if (o instanceof Number) return ((Number) o).intValue() != 0;
        return def;
    }
    private static float numVal(Object o, float def) { return o instanceof Number ? ((Number) o).floatValue() : def; }
    private static long longVal(Object o, long def) { return o instanceof Number ? ((Number) o).longValue() : def; }

    /** Minimal strict JSON parser supporting objects, arrays, strings, numbers, booleans and null. */
    private static final class JsonParser {
        private final String s;
        private int pos;

        JsonParser(String s) { this.s = s; }

        Object parse() {
            skipWs();
            Object v = readValue();
            skipWs();
            if (pos != s.length()) throw new IllegalArgumentException("Trailing characters at index " + pos);
            return v;
        }

        private void skipWs() {
            while (pos < s.length()) {
                char c = s.charAt(pos);
                if (c == ' ' || c == '\t' || c == '\n' || c == '\r') pos++;
                else break;
            }
        }

        private Object readValue() {
            skipWs();
            if (pos >= s.length()) throw new IllegalArgumentException("Unexpected end of JSON");
            char c = s.charAt(pos);
            switch (c) {
                case '{': return readObject();
                case '[': return readArray();
                case '"': return readString();
                case 't': expect("true"); return Boolean.TRUE;
                case 'f': expect("false"); return Boolean.FALSE;
                case 'n': expect("null"); return null;
                default: return readNumber();
            }
        }

        private void expect(String lit) {
            if (!s.startsWith(lit, pos)) throw new IllegalArgumentException("Invalid token at index " + pos);
            pos += lit.length();
        }

        private Map<String, Object> readObject() {
            pos++; // '{'
            Map<String, Object> m = new LinkedHashMap<>();
            skipWs();
            if (pos < s.length() && s.charAt(pos) == '}') { pos++; return m; }
            while (true) {
                skipWs();
                if (pos >= s.length() || s.charAt(pos) != '"') throw new IllegalArgumentException("Expected key at index " + pos);
                String k = readString();
                skipWs();
                if (pos >= s.length() || s.charAt(pos) != ':') throw new IllegalArgumentException("Expected ':' at index " + pos);
                pos++;
                m.put(k, readValue());
                skipWs();
                if (pos >= s.length()) throw new IllegalArgumentException("Unterminated object");
                char ch = s.charAt(pos++);
                if (ch == '}') return m;
                if (ch != ',') throw new IllegalArgumentException("Expected ',' or '}' at index " + (pos - 1));
            }
        }

        private List<Object> readArray() {
            pos++; // '['
            List<Object> list = new ArrayList<>();
            skipWs();
            if (pos < s.length() && s.charAt(pos) == ']') { pos++; return list; }
            while (true) {
                list.add(readValue());
                skipWs();
                if (pos >= s.length()) throw new IllegalArgumentException("Unterminated array");
                char ch = s.charAt(pos++);
                if (ch == ']') return list;
                if (ch != ',') throw new IllegalArgumentException("Expected ',' or ']' at index " + (pos - 1));
            }
        }

        private String readString() {
            pos++; // '"'
            StringBuilder sb = new StringBuilder();
            while (pos < s.length()) {
                char c = s.charAt(pos++);
                if (c == '"') return sb.toString();
                if (c == '\\') {
                    if (pos >= s.length()) throw new IllegalArgumentException("Unterminated escape");
                    char e = s.charAt(pos++);
                    switch (e) {
                        case '"': case '\\': case '/': sb.append(e); break;
                        case 'b': sb.append('\b'); break;
                        case 'f': sb.append('\f'); break;
                        case 'n': sb.append('\n'); break;
                        case 'r': sb.append('\r'); break;
                        case 't': sb.append('\t'); break;
                        case 'u':
                            if (pos + 4 > s.length()) throw new IllegalArgumentException("Invalid unicode escape");
                            sb.append((char) Integer.parseInt(s.substring(pos, pos + 4), 16));
                            pos += 4;
                            break;
                        default: throw new IllegalArgumentException("Unknown escape '\\" + e + "'");
                    }
                } else {
                    sb.append(c);
                }
            }
            throw new IllegalArgumentException("Unterminated string");
        }

        private Number readNumber() {
            int start = pos;
            if (s.charAt(pos) == '-') pos++;
            boolean isFloat = false;
            while (pos < s.length()) {
                char c = s.charAt(pos);
                if (c >= '0' && c <= '9') pos++;
                else if (c == '.' || c == 'e' || c == 'E' || c == '+' || c == '-') {
                    if (c == '.' || c == 'e' || c == 'E') isFloat = true;
                    if ((c == '+' || c == '-') && pos == start) throw new IllegalArgumentException("Invalid number at " + pos);
                    if ((c == '+' || c == '-') && s.charAt(pos - 1) != 'e' && s.charAt(pos - 1) != 'E') break;
                    pos++;
                } else break;
            }
            String num = s.substring(start, pos);
            if (num.isEmpty() || "-".equals(num)) throw new IllegalArgumentException("Invalid number at index " + start);
            try {
                return isFloat ? Double.valueOf(num) : Long.valueOf(num);
            } catch (NumberFormatException ex) {
                throw new IllegalArgumentException("Invalid number '" + num + "'", ex);
            }
        }
    }
}
