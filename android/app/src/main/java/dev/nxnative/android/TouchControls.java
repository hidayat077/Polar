package dev.nxnative.android;

import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.text.InputType;
import android.util.TypedValue;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.TextView;
import android.widget.Toast;

import java.util.Arrays;
import java.util.List;

/**
 * The on-screen controls over the game's SurfaceView: a virtual Pro Controller drawn by the launcher and driven by the host. The view lays the controls out in dp around
 * the letterboxed 16:9 picture, hands the layout to the host (nxhost_touch_controls_set) and passes every touch on (nxhost_input_touch); the host decides what each touch
 * drives, a control (its buttons and sticks go to the game as the handheld controller, dm_input_set) or the game's touchscreen, so a touch on a control never reaches the
 * touchscreen. The view reads back what each control holds to draw it and to give a haptic tick on each press.
 * The small button at the top centre (faint, its touch area larger than its drawing) shows or hides the controls; holding it opens the in-game panel. Settings ›
 * Show / hide button (and the panel's controls rows) turns it off: the controls then always show (in Auto, while no gamepad is connected). They hide by themselves
 * while a gamepad is connected and come back when the last one goes.
 * The "On-screen controls" setting (Settings, the in-game panel; for every game): Auto (the default) draws nothing while a gamepad is connected, not even the show /
 * hide button or the panel's handle (Back or the gamepad's Home button opens the panel), and everything comes back when the last one goes; On keeps them with a gamepad
 * too; Off never draws them, and every touch is the game's touchscreen.
 */
final class TouchControls extends View {
    // DM_BTN_* (dm/host/dm_input.h, nn::hid::NpadButton order)
    private static final long A = 1, B = 1 << 1, X = 1 << 2, Y = 1 << 3, LS = 1 << 4, RS = 1 << 5, L = 1 << 6, R = 1 << 7, ZL = 1 << 8, ZR = 1 << 9,
            PLUS = 1 << 10, MINUS = 1 << 11, LEFT = 1 << 12, UP = 1 << 13, RIGHT = 1 << 14, DOWN = 1 << 15;
    private static final int BUTTON = 0, STICK = 1, DPAD = 2, MAX = 24;   // input_map.h NXT_*, NXT_MAX
    private static final int SHAPE_ROUND = 0, SHAPE_SHOULDER = 1;

    private final boolean input;   // the host takes touches (nxhost_input_touch)
    private boolean preview;       // standalone launcher preview editor (no native host attached)
    private String titleId;        // active game title ID (null = Global Default or explicit template preview)
    private String fixedProfileId; // non-null when preview-editing a specific profile ID directly
    private TouchLayoutSpec.Profile profile = new TouchLayoutSpec.Profile(TouchLayoutSpec.ID_DEFAULT, "Default");
    private TouchLayoutSpec.ScreenLayout scrLayout = new TouchLayoutSpec.ScreenLayout();
    private SharedPreferences prefs() { return Prefs.open(getContext(), "touch_controls"); }   // read again when the other process wrote it (Prefs.open)
    private void note(String msg) { if (input) Native.note(msg); }
    private boolean available;     // the host takes a layout (nxhost_touch_controls_set): the controls can be drawn
    private boolean shown = true, gamepad;
    private boolean button = true;   // the show / hide button is there (toggleButton): without it the controls are never hidden by it
    private boolean clean;         // the clean picture: nothing drawn, every touch is the game's
    private boolean touchscreen = true;   // universal Settings › Controls › Game touchscreen
    private final java.util.HashSet<Integer> ignoredPointers = new java.util.HashSet<>();
    private int mode = MODE_AUTO;   // the "On-screen controls" setting (setMode)
    private int leftStickMode = TouchLayoutSpec.LSTICK_STANDARD;
    private boolean autoRunLock;
    private int rightStickMode = TouchLayoutSpec.RSTICK_STANDARD;
    private float cameraSens = TouchLayoutSpec.DEFAULT_CAMERA_SENS;
    private float opacity, scale;
    private boolean haptics;

    // Synthetic off-screen left & right sticks (input_map.c NXT_STICK)
    private static final int SYNTH_CAM_ID = 9001, SYNTH_LSTICK_ID = 9002, SYNTH_EXTRA_BASE = 9100;
    private static final float SYNTH_X = -10.0f, SYNTH_Y = -10.0f, SYNTH_LX = -12.0f, SYNTH_LY = -10.0f, SYNTH_R = 0.2f;
    private int camId = -1;
    private boolean camSynthDown, camTickScheduled;
    private float camAnchorX, camAnchorY, camLastX, camLastY, camFloatX, camFloatY, camFloatR;
    private final float[] camBudget = new float[2];
    private final float[] camTmp = new float[2];

    private int lstickId = -1;
    private boolean lstickSynthDown, autoRunActive, autoRunHover;
    private float lstickAnchorX, lstickAnchorY, lstickFloatX, lstickFloatY, lstickFloatR;
    private final float[] lstickTmp = new float[2];
    private final RectF autoRunPill = new RectF();

    private final boolean[] toggleLatched = new boolean[MAX];
    private final int[] turboPtr = new int[MAX];
    private final boolean[] turboPhase = new boolean[MAX];
    private boolean turboScheduled;
    private final Runnable turboTick = new Runnable() {
        @Override public void run() {
            turboScheduled = false;
            if (!active() || editing) { releaseSpecialExtras(); return; }
            boolean any = false;
            int w = getWidth(), h = getHeight();
            for (int i = 0; i < n; i++) {
                if (turboPtr[i] < 0) continue;
                any = true;
                turboPhase[i] = !turboPhase[i];
                if (input && w > 0 && h > 0) {
                    Native.touch(turboPhase[i] ? MotionEvent.ACTION_DOWN : MotionEvent.ACTION_UP,
                            SYNTH_EXTRA_BASE + i, cx[i] / w, cy[i] / h);
                }
            }
            if (any) {
                turboScheduled = true;
                postDelayed(this, 50);
                invalidate();
            }
        }
    };
    private final Runnable camTick = new Runnable() {
        @Override public void run() {
            camTickScheduled = false;
            if (rightStickMode != TouchLayoutSpec.RSTICK_TOUCHPAD || !active() || editing) {
                endCamPointer(true);
                return;
            }
            TouchLayoutSpec.touchpadStepBudget(camBudget, camTmp);
            if (camTmp[0] != 0f || camTmp[1] != 0f) {
                if (!camSynthDown) {
                    camSynthDown = true;
                    sendSynthCam(MotionEvent.ACTION_DOWN, 0f, 0f);
                }
                sendSynthCam(MotionEvent.ACTION_MOVE, camTmp[0], camTmp[1]);
                camTickScheduled = true;
                postDelayed(this, 16);
            } else if (camId >= 0) {
                if (camSynthDown) sendSynthCam(MotionEvent.ACTION_MOVE, 0f, 0f);
            } else {
                releaseSynthCam();
            }
        }
    };

    // The layout in pixels, as the host has it (only visible controls, packed 0..n-1)
    private int n;
    private final int[] kind = new int[MAX], stick = new int[MAX], shape = new int[MAX], ctlGroup = new int[MAX], ctlMode = new int[MAX];
    private final long[] buttons = new long[MAX];
    private final float[] cx = new float[MAX], cy = new float[MAX], r = new float[MAX];
    private final String[] label = new String[MAX];
    private float tx, ty, tr;      // the show / hide button
    private float picX, picY, picW = 1, picH = 1;   // the game's picture in the view, normalized

    // The user's layout, one per screen shape (prof: the view's size in steps of 40 units, so a foldable's two screens keep one each):
    // 0..14 are standard Pro Controller controls, 15..23 are user-added extra / combo buttons.
    private static final int GROUPS = MAX;
    private String prof;
    private final float[] gdx = new float[GROUPS], gdy = new float[GROUPS], gsc = new float[GROUPS];
    private float placeX = 0.5f, placeY = 0.5f;
    private boolean stretch;   // the replay stretches the picture over the whole view (DM_VK_STRETCH)
    private int pictureSize = PictureFit.SIZE_MAX;   // the picture's share of its fitted or stretched size (DM_VK_PICTURE_SIZE), %
    /** Stretch to screen and the picture size (GameActivity: from the game's environment at start, and the in-game panel's Picture rows while it runs, which send the
     *  host the same values): touches map to the rectangle the present draws (PictureFit.rect) */
    private float aspect = 16f / 9f;   // the picture's shape when fitted (DM_VK_PICTURE_ASPECT: 4:3 with Game settings › Aspect ratio 4:3)
    void setAspect(float a) { if (a > 0 && a != aspect) { aspect = a; layout(getWidth(), getHeight()); invalidate(); } }
    void setPicture(boolean on, int sizePct) {
        int sz = PictureFit.size(sizePct);
        if (stretch == on && pictureSize == sz) return;
        stretch = on; pictureSize = sz;
        layout(getWidth(), getHeight()); invalidate();
    }
    private final RectF[] gbox = new RectF[GROUPS];
    // The layout editor (startEditLayout): touches move the groups and the picture instead of going to the host
    private boolean editing, editDirty;
    private int dragG = -1, dragId = -1, pinchId = -1;   // dragG: a group, GROUPS for the picture
    private float lastX, lastY, pinchD0, pinchS0;
    private int selected = -1;                 // the control the editor's tools act on (group index 0..GROUPS-1)
    private final RectF[] sizeTool = new RectF[5];   // Row 2: −, +, Hide/Del, + Combo, Hidden(N)
    private final RectF[] tool = new RectF[5];       // Row 1: Top, Centre, Bottom, Reset, Done
    private static final String[] TOOL = {"Top", "Centre", "Bottom", "Reset", "Done"};

    private final long[] pressed = new long[MAX], prev = new long[MAX];
    private final float[] sticks = new float[4];
    private int toggleId = -1;
    private boolean toggleLong;
    private final Runnable longPress = () -> { toggleLong = true; performHapticFeedback(HapticFeedbackConstants.LONG_PRESS); settings(); };

    private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG), line = new Paint(Paint.ANTI_ALIAS_FLAG), text = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path path = new Path();
    private final RectF rect = new RectF();

    TouchControls(Context c, boolean input) {
        super(c);
        this.input = input;
        opacity = prefs().getFloat("opacity", 0.6f);
        scale = prefs().getFloat("scale", 1f);
        haptics = prefs().getBoolean("haptics", true);
        shown = prefs().getBoolean("shown", true);
        Arrays.fill(turboPtr, -1);
        line.setStyle(Paint.Style.STROKE);
        text.setTextAlign(Paint.Align.CENTER);
        text.setFakeBoldText(true);
        setHapticFeedbackEnabled(true);
    }

    /** Standalone launcher preview editor mode (draws and edits without a native host). */
    void setPreviewMode(boolean on) {
        preview = on;
        if (on) available = true;
        relayout();
        invalidate();
    }

    /** Binds a game title ID so its assigned/custom profile is loaded and edited. */
    void setTitleId(String id) {
        String norm = (id == null || id.trim().isEmpty()) ? null : TouchLayoutSpec.normTitle(id);
        if (java.util.Objects.equals(titleId, norm)) return;
        titleId = norm;
        prof = null;
        relayout();
        invalidate();
    }

    /** Binds an explicit profile ID for direct preview editing (e.g., "default" or "tpl:..."). */
    void setPreviewProfileId(String profileId) {
        fixedProfileId = profileId;
        prof = null;
        relayout();
        invalidate();
    }

    String titleId() { return titleId; }
    TouchLayoutSpec.Profile currentProfile() { return profile; }

    /** Reloads active profile from SharedPreferences and pushes updated layout to the host immediately. */
    void reloadProfile() {
        prof = null;
        relayout();
        invalidate();
    }


    /** A gamepad connected (the controls hide) or the last one gone (they come back, unless the user hid them) */
    void setGamepad(boolean connected) {
        if (gamepad == connected) return;
        gamepad = connected;
        note("on-screen controls " + (active() ? "shown" : "hidden") + (connected ? ": a gamepad is connected" : ": no gamepad"));
        tell();
        apply();
    }

    /** The clean picture: draw no controls and give every touch to the game. The view stays present so its touch path still runs; the user's
     *  shown / mode / gamepad state is untouched, so showing everything returns to it. */
    void setClean(boolean hidden) {
        if (clean == hidden) return;
        clean = hidden;
        apply();
        invalidate();
    }

    /** Universal Settings › Controls › Game touchscreen: when off, touches that miss on-screen controls are not sent to the game's touchscreen */
    void setTouchscreen(boolean on) {
        if (touchscreen == on) return;
        touchscreen = on;
        ignoredPointers.clear();
        note("game touchscreen " + (on ? "enabled" : "disabled"));
    }

    boolean normalVisible() { return mode == MODE_ON || mode == MODE_AUTO && !gamepad; }

    private boolean active() { return visible() && (shown || !button) && !clean && (mode == MODE_ON || !gamepad); }

    static final int MODE_AUTO = 0, MODE_ON = 1, MODE_OFF = 2;
    static final String[] MODE_NAMES = {"Auto", "On", "Off"};
    /** The "On-screen controls" setting, kept for every game: Auto (hidden while a gamepad is connected), On or Off */
    static int mode(Context c) { int m = Prefs.open(c, "touch_controls").getInt("mode", MODE_AUTO); return m >= 0 && m < MODE_NAMES.length ? m : MODE_AUTO; }
    static void mode(Context c, int m) { Prefs.open(c, "touch_controls").edit().putInt("mode", m).commit(); }
    /** A game's own mode if it has one, else the main screen's (key mode@<title ID>, same file) */
    static int mode(Context c, String titleId) {
        int m = Prefs.open(c, "touch_controls").getInt(Prefs.gameKey("mode", titleId), mode(c));
        return m >= 0 && m < MODE_NAMES.length ? m : mode(c);
    }
    static boolean ownMode(Context c, String titleId) { return Prefs.open(c, "touch_controls").contains(Prefs.gameKey("mode", titleId)); }
    /** null: back to the default */
    static void mode(Context c, String titleId, Integer m) {
        android.content.SharedPreferences.Editor e = Prefs.open(c, "touch_controls").edit();
        if (m == null) e.remove(Prefs.gameKey("mode", titleId)); else e.putInt(Prefs.gameKey("mode", titleId), m);
        e.commit();
    }
    /** Settings › Show / hide button: the small button at the top centre that shows or hides the controls (on by default), for every game */
    static boolean toggleButton(Context c) { return Prefs.open(c, "touch_controls").getBoolean("button", true); }
    static void toggleButton(Context c, boolean on) { Prefs.open(c, "touch_controls").edit().putBoolean("button", on).commit(); }
    /** The in-game panel's switch: kept, and applied at once */
    void setToggleButton(boolean on) {
        toggleButton(getContext(), on);
        button = on;
        note("on-screen controls: show / hide button " + (on ? "on" : "off"));
        apply();
    }

    /** Whether anything is drawn, the show / hide button included; onSwitch gets each change (GameActivity: the panel's handle) */
    private boolean visible() { return (available || preview) && (mode == MODE_ON || mode == MODE_AUTO && !gamepad); }
    java.util.function.Consumer<Boolean> onSwitch;
    private boolean told = true;
    private void tell() { boolean v = normalVisible(); if (v != told) { told = v; if (onSwitch != null) onSwitch.accept(v); } }

    void setMode(int m) {
        mode = m;
        note("on-screen controls: " + MODE_NAMES[m] + " (" + (active() ? "shown" : "hidden") + ")");
        tell();
        apply();
    }

    private void apply() {
        releaseSpecialExtras();
        if (!active() || editing) endLeftStick(true);
        if (!active() || editing || rightStickMode == TouchLayoutSpec.RSTICK_STANDARD) endCamPointer(true);
        if (input) Native.touchControlsEnable(active() && !editing);   // off: every touch in the picture is the game's touchscreen
        Arrays.fill(pressed, 0); Arrays.fill(prev, 0); Arrays.fill(sticks, 0);
        invalidate();
    }

    private void toggle() {
        shown = !shown;
        prefs().edit().putBoolean("shown", shown).commit();
        note("on-screen controls " + (active() ? "shown" : "hidden") + " by the user");
        apply();
    }

    @Override protected void onSizeChanged(int w, int h, int ow, int oh) {
        super.onSizeChanged(w, h, ow, oh);
        layout(w, h);
    }

    // ---- Layout: in units of 1/135 inch, scaled by the user's size, anchored to the screen's sides and its bottom, so the controls sit in the letterbox bars as far as they fit ----
    private int add(int k, long b, int s, int sh, float x, float y, float rad, String lb) {
        if (n >= MAX) return -1;
        kind[n] = k; buttons[n] = b; stick[n] = s; shape[n] = sh; cx[n] = x; cy[n] = y; r[n] = rad; label[n] = lb;
        ctlGroup[n] = n;
        ctlMode[n] = TouchLayoutSpec.MODE_NORMAL;
        return n++;
    }

    /** Pixels per layout unit: 1/135 inch from the screen's physical dpi, which is a dp on the phone the layout was tuned on (Honor PNM-N49's outer screen, 405 dpi at
     *  density 3), so the controls keep their physical size whatever the display size setting; the dp when the screen reports a dpi far from its density */
    private float unit() {
        android.util.DisplayMetrics dm = getResources().getDisplayMetrics();
        float ppi = (dm.xdpi + dm.ydpi) / 2, u = ppi / 135f;
        return u > dm.density * 0.6f && u < dm.density * 1.6f ? u : dm.density;
    }

    /** Where the picture sits in the free space by default: the middle; in a portrait window (Settings › Screen rotation: Automatic) the top, so the controls have the free area below it */
    private float defY() { return getHeight() > getWidth() ? 0f : 0.5f; }

    private void layout(int w, int h) {
        if (w <= 0 || h <= 0) return;
        float dp = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, 1, getResources().getDisplayMetrics()), u = unit();
        String key = Math.round(w / u / 40) + "x" + Math.round(h / u / 40);
        if (!key.equals(prof)) { prof = key; load(); }   // a new screen shape (a fold, an unfold): its own layout
        float[] p = PictureFit.rect(w, h, placeX, placeY, stretch, pictureSize, aspect);
        picX = p[0]; picY = p[1]; picW = p[2]; picH = p[3];
        if (input) { Native.picturePlace(placeX, placeY); Native.touchLayout(w, h, picX, picY, picW, picH); }
        // On a short screen (under 340 units high) everything shrinks with it
        float fit = Math.min(1f, h / u / 340f), d = u * scale * fit, m = 14 * u;
        // The controls take a band along the bottom no taller than a phone held in landscape (380 units, 2.8 inches): on a taller screen (a foldable's inner screen,
        // a tablet) they stay where the thumbs are, in the bottom corners, instead of spreading over its height
        float y0 = Math.max(0, h - 380 * d), bh = h - y0;
        float bar = picX * w;   // the width of each letterbox bar
        float rStick = 60 * d, rRight = 54 * d, rPad = 50 * d, rFace = 25 * d, rSh = 25 * d, rClick = 17 * d, off = 1.65f * rFace;
        n = 0;
        // Six separate round buttons across the top, each the size of A B X Y: − L ZL on the left, + R ZR on the right
        float shY = y0 + m + rSh, gap = 2 * rSh + 6 * d;
        add(BUTTON, MINUS, 0, SHAPE_ROUND, m + rSh, shY, rSh, "−");
        add(BUTTON, L, 0, SHAPE_ROUND, m + rSh + gap, shY, rSh, "L");
        add(BUTTON, ZL, 0, SHAPE_ROUND, m + rSh + 2 * gap, shY, rSh, "ZL");
        add(BUTTON, ZR, 0, SHAPE_ROUND, w - m - rSh - 2 * gap, shY, rSh, "ZR");
        add(BUTTON, R, 0, SHAPE_ROUND, w - m - rSh - gap, shY, rSh, "R");
        add(BUTTON, PLUS, 0, SHAPE_ROUND, w - m - rSh, shY, rSh, "+");
        // Left: the stick high, the D-pad low, centred in the bar when it is wide enough
        float top = shY + rSh + 10 * d;
        float lx = Math.max(m + rStick, bar / 2), ly = Math.max(y0 + bh * 0.45f, top + rStick);
        lstickFloatR = rStick;
        add(STICK, 0, 0, SHAPE_ROUND, lx, ly, rStick, "");
        add(DPAD, UP | DOWN | LEFT | RIGHT, 0, SHAPE_ROUND, Math.max(m + rPad, bar / 2), h - m - rPad, rPad, "");
        // L3 sits clear of the stick, not on top of it
        add(BUTTON, LS, 0, SHAPE_ROUND, lx + rStick + rClick + 8 * d, ly, rClick, "L3");
        // Right: the face buttons high (A right, B bottom, X top, Y left, as on a Switch), the right stick low
        float fx = Math.min(w - m - rFace - off, w - bar / 2), fy = ly;
        add(BUTTON, A, 0, SHAPE_ROUND, fx + off, fy, rFace, "A");
        add(BUTTON, B, 0, SHAPE_ROUND, fx, fy + off, rFace, "B");
        add(BUTTON, X, 0, SHAPE_ROUND, fx, fy - off, rFace, "X");
        add(BUTTON, Y, 0, SHAPE_ROUND, fx - off, fy, rFace, "Y");
        float rx = Math.min(w - m - rRight, w - bar / 2), ry = h - m - rRight;
        camFloatR = rRight;
        add(STICK, 0, 1, SHAPE_ROUND, rx, ry, rRight, "");
        // R3 sits clear of the right stick, on its left
        add(BUTTON, RS, 0, SHAPE_ROUND, rx - rRight - rClick - 8 * d, ry, rClick, "R3");
        // Push apart what still overlaps (a large size on a small screen): the later control moves towards the middle
        int baseCount = n;
        for (int pass = 0; pass < 4; pass++)
            for (int j = 0; j < baseCount; j++)
                for (int i = 0; i < j; i++) {
                    float dx = cx[j] - cx[i], dy = cy[j] - cy[i], need = r[i] + r[j] + 2 * d;
                    if (dx * dx + dy * dy >= need * need) continue;
                    float move = (float) Math.sqrt(Math.max(0, need * need - dy * dy)) - Math.abs(dx);
                    cx[j] += cx[j] < w / 2f ? move : -move;
                }
        // Extra / combo buttons fill slots 15..23 in the middle band before group transforms
        float exBaseY = Math.max(shY + rSh + 28 * d, y0 + bh * 0.35f);
        for (int ex = 0; ex < scrLayout.extras.size() && n < MAX; ex++) {
            TouchLayoutSpec.ExtraButton eb = scrLayout.extras.get(ex);
            float colOff = ((ex % 3) - 1) * (58 * d);
            float rowOff = (ex / 3) * (54 * d);
            int idx = add(BUTTON, eb.buttons, 0, eb.shape, w / 2f + colOff, Math.min(h - m - 28 * d, exBaseY + rowOff), 26 * d, eb.label);
            if (idx >= 0) ctlMode[idx] = eb.mode;
        }
        groups(w, h, u);
        releaseSpecialExtras();
        // Pack only visible controls so hidden controls (or sticks in floating/touchpad modes) cannot absorb touches or get drawn
        int out = 0;
        for (int i = 0; i < n; i++) {
            int g = ctlGroup[i];
            if (g < TouchLayoutSpec.BASE_COUNT && (scrLayout.hidden[g]
                    || (g == 6 && leftStickMode == TouchLayoutSpec.LSTICK_FLOATING)
                    || (g == 13 && rightStickMode != TouchLayoutSpec.RSTICK_STANDARD))) {
                gbox[g] = null;
                continue;
            }
            if (out != i) {
                kind[out] = kind[i]; buttons[out] = buttons[i]; stick[out] = stick[i]; shape[out] = shape[i];
                cx[out] = cx[i]; cy[out] = cy[i]; r[out] = r[i]; label[out] = label[i];
                ctlGroup[out] = ctlGroup[i]; ctlMode[out] = ctlMode[i];
            }
            out++;
        }
        n = out;
        if (selected >= GROUPS || (selected >= 0 && gbox[selected] == null)) selected = -1;
        tr = 10 * u; tx = w / 2f; ty = m + tr;   // small and faint (onDraw); its touch area is larger (onToggle)
        // The host's units: centres normalized to the view, radii in units of its height; a stick's grab ring is its own (input_map.c)
        if (preview) {
            available = true;
        } else {
            boolean synthR = rightStickMode != TouchLayoutSpec.RSTICK_STANDARD && n < MAX;
            boolean synthL = (leftStickMode == TouchLayoutSpec.LSTICK_FLOATING || autoRunLock) && (n + (synthR ? 1 : 0)) < MAX;
            int hostN = n + (synthR ? 1 : 0) + (synthL ? 1 : 0);
            float[] f = new float[hostN * 6];
            for (int i = 0; i < n; i++) {
                f[6 * i] = kind[i]; f[6 * i + 1] = buttons[i]; f[6 * i + 2] = stick[i];
                f[6 * i + 3] = cx[i] / w; f[6 * i + 4] = cy[i] / h; f[6 * i + 5] = r[i] / h;
            }
            int idx = n;
            if (synthR) {
                f[6 * idx] = STICK; f[6 * idx + 1] = 0; f[6 * idx + 2] = 1;
                f[6 * idx + 3] = SYNTH_X; f[6 * idx + 4] = SYNTH_Y; f[6 * idx + 5] = SYNTH_R;
                idx++;
            }
            if (synthL) {
                f[6 * idx] = STICK; f[6 * idx + 1] = 0; f[6 * idx + 2] = 0;
                f[6 * idx + 3] = SYNTH_LX; f[6 * idx + 4] = SYNTH_LY; f[6 * idx + 5] = SYNTH_R;
            }
            int kept = input ? Native.touchControlsSet(f) : -1;
            boolean was = available;
            available = kept == hostN;
            if (!available && was != available) note("on-screen controls: this host takes no layout (" + kept + "): not drawn");
        }
        if (!editing) note(String.format(java.util.Locale.ROOT, "on-screen controls: %d in a %dx%d view (%.1f dp high, %.2f px a unit, band from y %.0f, screen %s, profile %s%s), picture x %.3f y %.3f, size %.2f, opacity %.2f, %s",
                n, w, h, h / dp, u, y0, prof, profile.id, custom() ? ", custom" : "", picX, picY, scale, opacity, active() ? "shown" : "hidden")
                + (stretch || pictureSize < PictureFit.SIZE_MAX ? ", picture " + (stretch ? "stretched" : "fitted") + " at " + pictureSize + " %" : ""));
        apply();
    }

    // ---- The user's layout: groups moved and scaled, the picture placed, kept per screen shape ----
    private int groupOf(int i) { return ctlGroup[i]; }   // one editable control per group

    private String nameOf(int g) {
        if (g >= 0 && g < TouchLayoutSpec.BASE_COUNT) return TouchLayoutSpec.BASE_NAMES[g];
        int ex = g - TouchLayoutSpec.BASE_COUNT;
        if (ex >= 0 && ex < scrLayout.extras.size()) return scrLayout.extras.get(ex).label;
        return "control " + g;
    }

    /** Moves and scales each group as the user left it, around the centre of where the automatic layout put it, kept inside the view; gbox gets each group's bounds */
    private void groups(int w, int h, float u) {
        for (int g = 0; g < GROUPS; g++) {
            float sx = 0, sy = 0; int k = 0;
            for (int i = 0; i < n; i++) if (groupOf(i) == g) { sx += cx[i]; sy += cy[i]; k++; }
            if (k == 0) { gbox[g] = null; continue; }
            float mx = sx / k, my = sy / k, sc = gsc[g];
            float x0 = Float.MAX_VALUE, y0 = Float.MAX_VALUE, x1 = -Float.MAX_VALUE, y1 = -Float.MAX_VALUE;
            for (int i = 0; i < n; i++) {
                if (groupOf(i) != g) continue;
                cx[i] = mx + (cx[i] - mx) * sc + gdx[g] * u; cy[i] = my + (cy[i] - my) * sc + gdy[g] * u; r[i] *= sc;
                x0 = Math.min(x0, cx[i] - r[i]); y0 = Math.min(y0, cy[i] - r[i]); x1 = Math.max(x1, cx[i] + r[i]); y1 = Math.max(y1, cy[i] + r[i]);
            }
            float ox = x0 < 0 ? -x0 : x1 > w ? w - x1 : 0, oy = y0 < 0 ? -y0 : y1 > h ? h - y1 : 0;   // off the view: back inside
            if (ox != 0 || oy != 0) for (int i = 0; i < n; i++) if (groupOf(i) == g) { cx[i] += ox; cy[i] += oy; }
            gbox[g] = new RectF(x0 + ox, y0 + oy, x1 + ox, y1 + oy);
        }
    }

    private boolean custom() {
        return scrLayout != null && scrLayout.isCustomized(defY());
    }

    private void load() {
        button = toggleButton(getContext());
        if (fixedProfileId != null) profile = TouchProfiles.loadById(getContext(), fixedProfileId);
        else if (titleId != null) profile = TouchProfiles.loadForGame(getContext(), titleId);
        else profile = TouchProfiles.loadDefault(getContext());

        opacity = profile.opacity;
        scale = profile.scale;
        haptics = profile.haptics;
        leftStickMode = profile.leftStickMode;
        autoRunLock = profile.autoRunLock;
        rightStickMode = profile.rightStickMode;
        cameraSens = profile.cameraSens;
        scrLayout = profile.screenFor(prof, !editing || !TouchLayoutSpec.isTemplate(profile.id));
        syncArraysFromScreen();
    }

    private void syncArraysFromScreen() {
        Arrays.fill(gdx, 0f);
        Arrays.fill(gdy, 0f);
        Arrays.fill(gsc, 1f);
        for (int g = 0; g < TouchLayoutSpec.BASE_COUNT; g++) {
            gdx[g] = scrLayout.dx[g];
            gdy[g] = scrLayout.dy[g];
            gsc[g] = scrLayout.sc[g];
        }
        for (int ex = 0; ex < scrLayout.extras.size() && TouchLayoutSpec.BASE_COUNT + ex < GROUPS; ex++) {
            TouchLayoutSpec.ExtraButton eb = scrLayout.extras.get(ex);
            int g = TouchLayoutSpec.BASE_COUNT + ex;
            gdx[g] = eb.dx; gdy[g] = eb.dy; gsc[g] = eb.sc;
        }
        placeX = scrLayout.placeX;
        placeY = Float.isNaN(scrLayout.placeY) ? defY() : scrLayout.placeY;
    }

    private void syncScreenFromArrays() {
        profile.opacity = opacity;
        profile.scale = scale;
        profile.haptics = haptics;
        profile.leftStickMode = leftStickMode;
        profile.autoRunLock = autoRunLock;
        profile.rightStickMode = rightStickMode;
        profile.cameraSens = cameraSens;
        for (int g = 0; g < TouchLayoutSpec.BASE_COUNT; g++) {
            scrLayout.dx[g] = gdx[g];
            scrLayout.dy[g] = gdy[g];
            scrLayout.sc[g] = gsc[g];
        }
        for (int ex = 0; ex < scrLayout.extras.size() && TouchLayoutSpec.BASE_COUNT + ex < GROUPS; ex++) {
            TouchLayoutSpec.ExtraButton eb = scrLayout.extras.get(ex);
            int g = TouchLayoutSpec.BASE_COUNT + ex;
            eb.dx = gdx[g]; eb.dy = gdy[g]; eb.sc = gsc[g];
        }
        scrLayout.placeX = placeX;
        scrLayout.placeY = placeY;
        if (prof != null) profile.screens.put(prof, scrLayout);
    }

    private boolean canWriteDirectly() {
        if (fixedProfileId != null) return !TouchLayoutSpec.isPreset(fixedProfileId);
        if (titleId == null) return true;
        return profile.id != null && profile.id.startsWith(TouchLayoutSpec.PREFIX_GAME);
    }

    private void forkIfDefaultOrPreset() {
        if (fixedProfileId != null || titleId == null) return;
        if (TouchLayoutSpec.ID_DEFAULT.equals(profile.id) || TouchLayoutSpec.isPreset(profile.id)) {
            profile = TouchProfiles.forkGameToCustom(getContext(), titleId, profile);
            scrLayout = profile.screenFor(prof, true);
            note("on-screen controls: branched to custom layout for " + titleId);
        }
    }

    private void saveLayout() {
        syncScreenFromArrays();
        if (editing && titleId != null && fixedProfileId == null && TouchLayoutSpec.isTemplate(profile.id)) {
            editDirty = true;   // defer shared template decision until Done
            return;
        }
        forkIfDefaultOrPreset();
        if (canWriteDirectly() || fixedProfileId != null && !TouchLayoutSpec.isPreset(fixedProfileId)) {
            TouchProfiles.saveProfile(getContext(), profile);
        } else if (titleId == null && fixedProfileId == null) {
            TouchProfiles.saveProfile(getContext(), profile);
        }
    }

    private void relayout() { layout(getWidth(), getHeight()); }

    /** Where the picture sits vertically on this screen: 0 top, 0.5 centred, 1 bottom (the panel's Picture row); never scaled or cropped */
    float picturePosition() { return placeY; }
    void setPicturePosition(float y) {
        if (prof == null) return;   // not laid out yet
        placeY = Math.max(0, Math.min(1, y));
        relayout(); saveLayout();
        note(String.format(java.util.Locale.ROOT, "picture placed at y %.2f of the free space on screen %s", placeY, prof));
    }

    /** Run when the editor opens, before it draws: closes what opened it (the in-game panel sets it to its close) and hides what lies over the controls (Paused) */
    Runnable onEditStart;
    /** Run when the editor closes (Done): shows again what onEditStart hid */
    Runnable onEditEnd;

    boolean editing() { return editing; }

    /** The layout editor: drag a group of controls to move it, pinch it to resize it, drag the picture to move it into the black bars; Done keeps it for this screen shape */
    void startEditLayout() {
        if (editing || prof == null) return;
        if (onEditStart != null) onEditStart.run();
        editing = true; editDirty = false; shown = true; gamepad = false;
        note("on-screen controls: the layout editor is open (screen " + prof + ")");
        apply();
    }

    private void endEditLayout() {
        editing = false; dragG = -1; dragId = -1; pinchId = -1; selected = -1;
        boolean askTemplateChoice = editDirty && titleId != null && fixedProfileId == null && TouchLayoutSpec.isTemplate(profile.id);
        syncScreenFromArrays();
        if (askTemplateChoice) {
            relayout();
            showTemplateSaveDialog();
            return;
        }
        saveLayout();
        relayout();
        if (onEditEnd != null) onEditEnd.run();
    }

    private void showTemplateSaveDialog() {
        Context ctx = getContext();
        String tplName = profile.name;
        CharSequence[] items = {
                "Save as custom layout for this game",
                "Update template \"" + tplName + "\" (affects other games using it)",
                "Save as new template...",
                "Discard changes"
        };
        new AlertDialog.Builder(ctx)
                .setTitle("Save layout changes?")
                .setItems(items, (d, which) -> {
                    if (which == 0) {
                        profile = TouchProfiles.forkGameToCustom(ctx, titleId, profile);
                        scrLayout = profile.screenFor(prof, true);
                        relayout();
                        if (onEditEnd != null) onEditEnd.run();
                    } else if (which == 1) {
                        TouchProfiles.saveProfile(ctx, profile);
                        relayout();
                        if (onEditEnd != null) onEditEnd.run();
                    } else if (which == 2) {
                        promptSaveAsNewTemplate(ctx, tplName + " (copy)", () -> {
                            relayout();
                            if (onEditEnd != null) onEditEnd.run();
                        });
                    } else {
                        prof = null;
                        relayout();
                        if (onEditEnd != null) onEditEnd.run();
                    }
                })
                .setCancelable(false)
                .show();
    }

    private void promptSaveAsNewTemplate(Context ctx, String suggest, Runnable after) {
        EditText et = new EditText(ctx);
        et.setInputType(InputType.TYPE_CLASS_TEXT);
        et.setText(suggest);
        et.setSelectAllOnFocus(true);
        new AlertDialog.Builder(ctx)
                .setTitle("Template name")
                .setView(et)
                .setPositiveButton("Save", (d, w) -> {
                    TouchLayoutSpec.Profile created = TouchProfiles.createTemplate(ctx, et.getText().toString(), profile);
                    if (titleId != null) TouchProfiles.assign(ctx, titleId, created.id);
                    prof = null;
                    after.run();
                })
                .setNegativeButton("Cancel", (d, w) -> showTemplateSaveDialog())
                .show();
    }

    private void resetLayout() {
        scrLayout.reset(defY());
        syncArraysFromScreen();
        selected = -1;
        editDirty = true;
        relayout(); saveLayout();
    }

    /** The picture's position on this screen (the in-game panel's Picture rows): Top / Centre / Bottom of the free space */
    void positionRows(Context ctx, LinearLayout box) {
        TextView t = new TextView(ctx);
        t.setText(Tx.s(dev.nxnative.android.R.string.game_position_this_screen));
        android.widget.RadioGroup rg = new android.widget.RadioGroup(ctx);
        rg.setOrientation(LinearLayout.HORIZONTAL);
        String[] names = {Tx.s(dev.nxnative.android.R.string.game_top), Tx.s(dev.nxnative.android.R.string.game_centre), Tx.s(dev.nxnative.android.R.string.game_bottom)};
        float[] at = {0, 0.5f, 1};
        for (int i = 0; i < 3; i++) {
            android.widget.RadioButton b = new android.widget.RadioButton(ctx);
            b.setText(names[i]); b.setId(4100 + i);   // fixed: the panel is built again on each open and each look change (generateViewId would climb into the other rows' ids)
            rg.addView(b);
            if (Math.abs(placeY - at[i]) < 0.01f) b.setChecked(true);
            float y = at[i];
            b.setOnCheckedChangeListener((v, on) -> { if (on) setPicturePosition(y); });
        }
        box.addView(t); box.addView(rg);
    }

    // ---- The editor's touches ----
    private boolean editTouch(MotionEvent e) {
        int act = e.getActionMasked(), i = e.getActionIndex(), id = e.getPointerId(i);
        float x = e.getX(i), y = e.getY(i);
        switch (act) {
            case MotionEvent.ACTION_DOWN: {
                for (int k = 0; k < sizeTool.length; k++) if (sizeTool[k] != null && sizeTool[k].contains(x, y)) { actionToolTap(k); return true; }
                for (int k = 0; k < tool.length; k++) if (tool[k] != null && tool[k].contains(x, y)) { toolTap(k); return true; }
                dragG = -1;
                float pad = 10 * unit();
                for (int g = 0; g < GROUPS; g++)
                    if (gbox[g] != null && x >= gbox[g].left - pad && x <= gbox[g].right + pad && y >= gbox[g].top - pad && y <= gbox[g].bottom + pad) { dragG = selected = g; break; }
                if (dragG < 0 && x >= picX * getWidth() && x <= (picX + picW) * getWidth() && y >= picY * getHeight() && y <= (picY + picH) * getHeight()) { dragG = GROUPS; selected = -1; }
                else if (dragG < 0) selected = -1;
                dragId = id; lastX = x; lastY = y;
                invalidate();
                return true;
            }
            case MotionEvent.ACTION_POINTER_DOWN:
                if (dragG >= 0 && dragG < GROUPS && pinchId < 0) {
                    int j = e.findPointerIndex(dragId);
                    if (j < 0) return true;
                    pinchId = id; pinchD0 = (float) Math.hypot(x - e.getX(j), y - e.getY(j)); pinchS0 = gsc[dragG];
                }
                return true;
            case MotionEvent.ACTION_MOVE: {
                int j = e.findPointerIndex(dragId);
                if (dragG < 0 || j < 0) return true;
                float mx = e.getX(j), my = e.getY(j), u = unit();
                if (pinchId >= 0) {
                    int q = e.findPointerIndex(pinchId);
                    if (q >= 0 && pinchD0 > 0) {
                        gsc[dragG] = Math.max(0.5f, Math.min(2f, pinchS0 * (float) Math.hypot(mx - e.getX(q), my - e.getY(q)) / pinchD0));
                        editDirty = true;
                    }
                } else if (dragG < GROUPS) {
                    gdx[dragG] += (mx - lastX) / u; gdy[dragG] += (my - lastY) / u;
                    editDirty = true;
                } else {
                    float fx = getWidth() * (1 - picW), fy = getHeight() * (1 - picH);
                    if (fx > 1) placeX = snap(placeX + (mx - lastX) / fx);
                    if (fy > 1) placeY = snap(placeY + (my - lastY) / fy);
                    editDirty = true;
                }
                lastX = mx; lastY = my;
                relayout();
                return true;
            }
            case MotionEvent.ACTION_POINTER_UP:
                if (id == pinchId) pinchId = -1;
                else if (id == dragId) { dragG = -1; dragId = -1; pinchId = -1; }
                return true;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                if (dragG == GROUPS) { placeX = snapEnd(placeX); placeY = snapEnd(placeY); relayout(); }
                dragG = -1; dragId = -1; pinchId = -1;
                saveLayout(); invalidate();
                return true;
            default:
                return true;
        }
    }

    // The picture's position: free while dragged (clamped), pulled to the top, the centre and the bottom near them
    private static float snap(float v) { return Math.max(0, Math.min(1, v)); }
    private static float snapEnd(float v) {
        for (float t : new float[] {0, 0.5f, 1}) if (Math.abs(v - t) < 0.06f) return t;
        return v;
    }

    /** Row 2 buttons: 0=shrink, 1=enlarge, 2=hide/del selected, 3=add combo, 4=show hidden dialog */
    private void actionToolTap(int k) {
        if (k == 0) resizeSelected(0.9f);
        else if (k == 1) resizeSelected(1.1f);
        else if (k == 2) hideOrDeleteSelected();
        else if (k == 3) showAddExtraDialog();
        else if (k == 4) showHiddenDialog();
    }

    /** The editor's − / + buttons: resize the selected control, 10 % a tap, within the layout's 50-200 % range */
    private void resizeSelected(float factor) {
        if (selected < 0 || selected >= GROUPS || gbox[selected] == null) return;
        float v = Math.max(0.5f, Math.min(2f, gsc[selected] * factor));
        if (v == gsc[selected]) return;
        gsc[selected] = v;
        editDirty = true;
        relayout();
        saveLayout();
        invalidate();
        if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
        note(String.format(java.util.Locale.ROOT, "on-screen controls: %s resized to %d %%", nameOf(selected), Math.round(v * 100)));
    }

    private void hideOrDeleteSelected() {
        if (selected < 0 || selected >= GROUPS || gbox[selected] == null) return;
        if (selected < TouchLayoutSpec.BASE_COUNT) {
            if (!scrLayout.canHideBase(selected)) {
                Toast.makeText(getContext(), "At least one control must remain visible", Toast.LENGTH_SHORT).show();
                return;
            }
            scrLayout.hidden[selected] = true;
        } else {
            int ex = selected - TouchLayoutSpec.BASE_COUNT;
            if (ex < 0 || ex >= scrLayout.extras.size()) return;
            scrLayout.extras.remove(ex);
        }
        selected = -1;
        editDirty = true;
        if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
        syncArraysFromScreen();
        relayout();
        saveLayout();
        invalidate();
    }

    private int hiddenBaseCount() {
        int c = 0;
        for (int i = 0; i < TouchLayoutSpec.BASE_COUNT; i++) if (scrLayout.hidden[i]) c++;
        return c;
    }

    private void showHiddenDialog() {
        Context ctx = getContext();
        int count = hiddenBaseCount();
        if (count == 0) {
            Toast.makeText(ctx, "No hidden controls", Toast.LENGTH_SHORT).show();
            return;
        }
        int[] indices = new int[count];
        String[] names = new String[count];
        int k = 0;
        for (int i = 0; i < TouchLayoutSpec.BASE_COUNT; i++) {
            if (scrLayout.hidden[i]) { indices[k] = i; names[k] = "Show " + TouchLayoutSpec.BASE_NAMES[i]; k++; }
        }
        new AlertDialog.Builder(ctx)
                .setTitle("Hidden controls")
                .setItems(names, (d, which) -> {
                    int g = indices[which];
                    scrLayout.hidden[g] = false;
                    selected = g;
                    editDirty = true;
                    relayout(); saveLayout(); invalidate();
                })
                .setPositiveButton("Show all", (d, w) -> {
                    Arrays.fill(scrLayout.hidden, false);
                    editDirty = true;
                    relayout(); saveLayout(); invalidate();
                })
                .setNegativeButton("Close", null)
                .show();
    }

    private void showAddExtraDialog() {
        Context ctx = getContext();
        if (!scrLayout.canAddExtra()) {
            Toast.makeText(ctx, "Maximum extra buttons reached (" + TouchLayoutSpec.MAX_EXTRAS + ")", Toast.LENGTH_SHORT).show();
            return;
        }
        ScrollView sv = new ScrollView(ctx);
        LinearLayout box = new LinearLayout(ctx);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(16 * getResources().getDisplayMetrics().density);
        box.setPadding(pad, pad / 2, pad, pad / 2);

        TextView lblTitle = new TextView(ctx);
        lblTitle.setText("Label (blank = auto combo name):");
        EditText labelInput = new EditText(ctx);
        labelInput.setHint("e.g. L+R");
        labelInput.setInputType(InputType.TYPE_CLASS_TEXT);
        box.addView(lblTitle);
        box.addView(labelInput);

        TextView shTitle = new TextView(ctx);
        shTitle.setText("Shape:");
        RadioGroup shGrp = new RadioGroup(ctx);
        shGrp.setOrientation(RadioGroup.HORIZONTAL);
        RadioButton shRound = new RadioButton(ctx); shRound.setText("Round"); shRound.setId(4200);
        RadioButton shPill = new RadioButton(ctx); shPill.setText("Shoulder"); shPill.setId(4201);
        shGrp.addView(shRound); shGrp.addView(shPill); shGrp.check(4200);
        box.addView(shTitle);
        box.addView(shGrp);

        TextView mdTitle = new TextView(ctx);
        mdTitle.setText("Behavior:");
        RadioGroup mdGrp = new RadioGroup(ctx);
        mdGrp.setOrientation(RadioGroup.VERTICAL);
        for (int i = 0; i < TouchLayoutSpec.EXTRA_MODE_NAMES.length; i++) {
            RadioButton rb = new RadioButton(ctx);
            rb.setId(4210 + i);
            rb.setText(TouchLayoutSpec.EXTRA_MODE_NAMES[i]);
            mdGrp.addView(rb);
        }
        mdGrp.check(4210);
        box.addView(mdTitle);
        box.addView(mdGrp);

        TextView btnTitle = new TextView(ctx);
        btnTitle.setText("Buttons pressed (select 1 or more for combo):");
        box.addView(btnTitle);
        CheckBox[] cbs = new CheckBox[TouchLayoutSpec.BTN_BITS.length];
        for (int i = 0; i < cbs.length; i++) {
            CheckBox cb = new CheckBox(ctx);
            cb.setText(TouchLayoutSpec.BTN_NAMES[i]);
            box.addView(cb);
            cbs[i] = cb;
        }
        sv.addView(box);

        new AlertDialog.Builder(ctx)
                .setTitle("Add Extra / Combo Button")
                .setView(sv)
                .setPositiveButton("Add", (d, w) -> {
                    long mask = 0;
                    for (int i = 0; i < cbs.length; i++) if (cbs[i].isChecked()) mask |= TouchLayoutSpec.BTN_BITS[i];
                    if (mask == 0) {
                        Toast.makeText(ctx, "Pick at least one button", Toast.LENGTH_SHORT).show();
                        return;
                    }
                    int sh = shGrp.getCheckedRadioButtonId() == 4201 ? TouchLayoutSpec.SHAPE_SHOULDER : TouchLayoutSpec.SHAPE_ROUND;
                    int md = TouchLayoutSpec.clampExtraMode(mdGrp.getCheckedRadioButtonId() - 4210);
                    TouchLayoutSpec.ExtraButton eb = new TouchLayoutSpec.ExtraButton(mask, sh, labelInput.getText().toString(), 0f, 0f, 1f, md);
                    scrLayout.extras.add(eb);
                    selected = TouchLayoutSpec.BASE_COUNT + scrLayout.extras.size() - 1;
                    editDirty = true;
                    syncArraysFromScreen();
                    relayout();
                    saveLayout();
                    invalidate();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void toolTap(int k) {
        if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
        if (k <= 2) { placeY = k * 0.5f; editDirty = true; relayout(); saveLayout(); }
        else if (k == 3) resetLayout();
        else { endEditLayout(); note("on-screen controls: layout kept for screen " + prof + (custom() ? "" : " (the automatic one)")); }
        invalidate();
    }

    // ---- Touches: the show / hide button is the launcher's; every other pointer goes to the host ----
    private void send(int action, int id, float x, float y) { if (input) Native.touch(action, id, x / getWidth(), y / getHeight()); }

    private void sendSynthCam(int action, float sx, float sy) {
        if (!input || getWidth() <= 0 || getHeight() <= 0) return;
        float a = (float) getWidth() / getHeight();
        Native.touch(action, SYNTH_CAM_ID, SYNTH_X + (sx * SYNTH_R * 0.8f) / a, SYNTH_Y - (sy * SYNTH_R * 0.8f));
    }

    private void releaseSynthCam() {
        if (camSynthDown) {
            sendSynthCam(MotionEvent.ACTION_UP, 0f, 0f);
            camSynthDown = false;
        }
    }

    private void sendSynthLeft(int action, float sx, float sy) {
        if (!input || getWidth() <= 0 || getHeight() <= 0) return;
        float a = (float) getWidth() / getHeight();
        Native.touch(action, SYNTH_LSTICK_ID, SYNTH_LX + (sx * SYNTH_R * 0.8f) / a, SYNTH_LY - (sy * SYNTH_R * 0.8f));
    }

    private void releaseSynthLeft() {
        if (lstickSynthDown) {
            sendSynthLeft(MotionEvent.ACTION_UP, 0f, 0f);
            lstickSynthDown = false;
        }
    }

    private void cancelAutoRun() {
        if (autoRunActive) {
            autoRunActive = false;
            releaseSynthLeft();
            invalidate();
        }
    }

    private void endLeftStick(boolean immediate) {
        lstickId = -1;
        autoRunHover = false;
        lstickFloatX = lstickFloatY = 0f;
        if (immediate) {
            autoRunActive = false;
            releaseSynthLeft();
        } else if (!autoRunActive) {
            releaseSynthLeft();
        }
        invalidate();
    }

    private void releaseSpecialExtras() {
        removeCallbacks(turboTick);
        turboScheduled = false;
        int w = getWidth(), h = getHeight();
        for (int i = 0; i < MAX; i++) {
            if (toggleLatched[i] || turboPhase[i]) {
                if (input && w > 0 && h > 0 && i < n) {
                    Native.touch(MotionEvent.ACTION_UP, SYNTH_EXTRA_BASE + i, cx[i] / w, cy[i] / h);
                }
            }
            toggleLatched[i] = false;
            turboPtr[i] = -1;
            turboPhase[i] = false;
        }
    }

    private void endCamPointer(boolean immediate) {
        if (immediate) {
            removeCallbacks(camTick);
            camTickScheduled = false;
            camBudget[0] = 0f;
            camBudget[1] = 0f;
            boolean wasFloat = camId >= 0 && rightStickMode == TouchLayoutSpec.RSTICK_FLOATING;
            camId = -1;
            camFloatX = camFloatY = 0f;
            releaseSynthCam();
            if (wasFloat) invalidate();
            return;
        }
        camId = -1;
        if (rightStickMode == TouchLayoutSpec.RSTICK_TOUCHPAD) {
            TouchLayoutSpec.touchpadCapBudget(camBudget, TouchLayoutSpec.TOUCHPAD_RELEASE_CAP);
            if (Math.hypot(camBudget[0], camBudget[1]) >= 0.02f) {
                if (!camTickScheduled) {
                    camTickScheduled = true;
                    postDelayed(camTick, 16);
                }
            } else {
                removeCallbacks(camTick);
                camTickScheduled = false;
                releaseSynthCam();
            }
        } else {
            camFloatX = camFloatY = 0f;
            releaseSynthCam();
            invalidate();
        }
    }

    private int hitControlIndex(float x, float y) {
        for (int i = 0; i < n; i++) {
            if (TouchLayoutSpec.hitsControl(kind[i], cx[i], cy[i], r[i], x, y)) return i;
        }
        return -1;
    }

    private boolean hitsControl(float x, float y) { return hitControlIndex(x, y) >= 0; }

    private boolean onToggle(float x, float y) { float dx = x - tx, dy = y - ty, g = tr * 2.4f; return button && visible() && dx * dx + dy * dy <= g * g; }   // 24 units: a 48 dp target

    @Override public boolean onTouchEvent(MotionEvent e) {
        if (editing) return editTouch(e);
        int act = e.getActionMasked();
        if (clean) {   // nothing is drawn; every touch in the picture is the game's touchscreen (unless touchscreen is disabled)
            if (!touchscreen) {
                if (act == MotionEvent.ACTION_CANCEL) ignoredPointers.clear();
                return true;
            }
            switch (act) {
                case MotionEvent.ACTION_DOWN:
                case MotionEvent.ACTION_POINTER_DOWN:
                case MotionEvent.ACTION_UP:
                case MotionEvent.ACTION_POINTER_UP: {
                    int i = e.getActionIndex();
                    send(act, e.getPointerId(i), e.getX(i), e.getY(i));
                    break;
                }
                case MotionEvent.ACTION_MOVE:
                    for (int i = 0; i < e.getPointerCount(); i++) send(act, e.getPointerId(i), e.getX(i), e.getY(i));
                    break;
                case MotionEvent.ACTION_CANCEL:
                    send(act, 0, 0, 0);
                    break;
                default:
                    return true;
            }
            return true;
        }
        switch (act) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN: {
                int i = e.getActionIndex(), id = e.getPointerId(i);
                float px = e.getX(i), py = e.getY(i);
                int w = getWidth(), h = getHeight();
                if (toggleId < 0 && onToggle(px, py)) {
                    toggleId = id; toggleLong = false;
                    postDelayed(longPress, 600);
                    if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
                    return true;
                }
                if (autoRunActive && autoRunPill.contains(px, py)) {
                    cancelAutoRun();
                    ignoredPointers.add(id);
                    if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
                    return true;
                }
                int hitIdx = active() ? hitControlIndex(px, py) : -1;
                if (hitIdx >= 0 && ctlMode[hitIdx] == TouchLayoutSpec.MODE_TOGGLE) {
                    toggleLatched[hitIdx] = !toggleLatched[hitIdx];
                    if (input && w > 0 && h > 0) {
                        Native.touch(toggleLatched[hitIdx] ? MotionEvent.ACTION_DOWN : MotionEvent.ACTION_UP,
                                SYNTH_EXTRA_BASE + hitIdx, cx[hitIdx] / w, cy[hitIdx] / h);
                    }
                    ignoredPointers.add(id);
                    if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
                    invalidate();
                    return true;
                }
                if (hitIdx >= 0 && ctlMode[hitIdx] == TouchLayoutSpec.MODE_TURBO) {
                    turboPtr[hitIdx] = id;
                    turboPhase[hitIdx] = true;
                    if (input && w > 0 && h > 0) {
                        Native.touch(MotionEvent.ACTION_DOWN, SYNTH_EXTRA_BASE + hitIdx, cx[hitIdx] / w, cy[hitIdx] / h);
                    }
                    ignoredPointers.add(id);
                    if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
                    if (!turboScheduled) {
                        turboScheduled = true;
                        postDelayed(turboTick, 50);
                    }
                    invalidate();
                    return true;
                }
                if (autoRunActive && ((hitIdx >= 0 && ctlGroup[hitIdx] == 6) || (hitIdx < 0 && px < w * 0.5f))) {
                    cancelAutoRun();
                }
                if (hitIdx >= 0 && ctlGroup[hitIdx] == 6 && autoRunLock && leftStickMode == TouchLayoutSpec.LSTICK_STANDARD && lstickId < 0) {
                    lstickId = id;
                    lstickAnchorX = cx[hitIdx];
                    lstickAnchorY = cy[hitIdx];
                    autoRunHover = false;
                }
                if (hitIdx < 0 && active() && leftStickMode == TouchLayoutSpec.LSTICK_FLOATING && lstickId < 0 && px < w * 0.5f) {
                    lstickId = id;
                    lstickAnchorX = px;
                    lstickAnchorY = py;
                    lstickFloatX = lstickFloatY = 0f;
                    autoRunHover = false;
                    if (!lstickSynthDown) {
                        lstickSynthDown = true;
                        sendSynthLeft(MotionEvent.ACTION_DOWN, 0f, 0f);
                    } else {
                        sendSynthLeft(MotionEvent.ACTION_MOVE, 0f, 0f);
                    }
                    invalidate();
                    return true;
                }
                if (hitIdx < 0 && active() && rightStickMode != TouchLayoutSpec.RSTICK_STANDARD && camId < 0 && px >= w * 0.5f) {
                    removeCallbacks(camTick);
                    camTickScheduled = false;
                    camBudget[0] = 0f;
                    camBudget[1] = 0f;
                    camId = id;
                    camAnchorX = camLastX = px;
                    camAnchorY = camLastY = py;
                    camFloatX = camFloatY = 0f;
                    if (!camSynthDown) {
                        camSynthDown = true;
                        sendSynthCam(MotionEvent.ACTION_DOWN, 0f, 0f);
                    } else {
                        sendSynthCam(MotionEvent.ACTION_MOVE, 0f, 0f);
                    }
                    if (rightStickMode == TouchLayoutSpec.RSTICK_FLOATING) invalidate();
                    return true;
                }
                if (!touchscreen && hitIdx < 0) {
                    ignoredPointers.add(id);
                    return true;
                }
                send(act, id, px, py);
                break;
            }
            case MotionEvent.ACTION_MOVE:
                for (int i = 0; i < e.getPointerCount(); i++) {
                    int id = e.getPointerId(i);
                    if (id == lstickId) {
                        float mx = e.getX(i), my = e.getY(i), u = unit();
                        float dxU = (mx - lstickAnchorX) / u, dyU = (my - lstickAnchorY) / u, radU = lstickFloatR / u;
                        boolean wasHover = autoRunHover;
                        autoRunHover = autoRunLock && TouchLayoutSpec.inAutoRunLockZone(dxU, dyU, radU);
                        if (leftStickMode == TouchLayoutSpec.LSTICK_FLOATING) {
                            TouchLayoutSpec.floatingDeltaToStick(dxU, dyU, radU, lstickTmp);
                            lstickFloatX = lstickTmp[0];
                            lstickFloatY = lstickTmp[1];
                            if (!lstickSynthDown) {
                                lstickSynthDown = true;
                                sendSynthLeft(MotionEvent.ACTION_DOWN, 0f, 0f);
                            }
                            sendSynthLeft(MotionEvent.ACTION_MOVE, lstickFloatX, lstickFloatY);
                            invalidate();
                        } else {
                            send(act, id, mx, my);
                            if (autoRunLock || wasHover != autoRunHover) invalidate();
                        }
                    } else if (id == camId) {
                        float mx = e.getX(i), my = e.getY(i), u = unit();
                        if (rightStickMode == TouchLayoutSpec.RSTICK_TOUCHPAD) {
                            TouchLayoutSpec.touchpadAddDelta((mx - camLastX) / u, (my - camLastY) / u, cameraSens, camBudget);
                            camLastX = mx;
                            camLastY = my;
                            if (!camTickScheduled) camTick.run();
                        } else {
                            TouchLayoutSpec.floatingDeltaToStick((mx - camAnchorX) / u, (my - camAnchorY) / u, camFloatR / u, camTmp);
                            camFloatX = camTmp[0];
                            camFloatY = camTmp[1];
                            if (!camSynthDown) {
                                camSynthDown = true;
                                sendSynthCam(MotionEvent.ACTION_DOWN, 0f, 0f);
                            }
                            sendSynthCam(MotionEvent.ACTION_MOVE, camFloatX, camFloatY);
                            invalidate();
                        }
                    } else if (id != toggleId && !ignoredPointers.contains(id)) {
                        send(act, id, e.getX(i), e.getY(i));
                    }
                }
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP: {
                int i = e.getActionIndex(), id = e.getPointerId(i);
                if (id == toggleId) {
                    toggleId = -1;
                    removeCallbacks(longPress);
                    if (!toggleLong && onToggle(e.getX(i), e.getY(i))) toggle();
                    return true;
                }
                for (int k = 0; k < n; k++) {
                    if (turboPtr[k] == id) {
                        turboPtr[k] = -1;
                        if (turboPhase[k] && input && getWidth() > 0 && getHeight() > 0) {
                            Native.touch(MotionEvent.ACTION_UP, SYNTH_EXTRA_BASE + k, cx[k] / getWidth(), cy[k] / getHeight());
                        }
                        turboPhase[k] = false;
                        ignoredPointers.remove(id);
                        invalidate();
                        return true;
                    }
                }
                if (id == lstickId) {
                    if (autoRunLock && autoRunHover) {
                        autoRunActive = true;
                        autoRunHover = false;
                        lstickId = -1;
                        lstickFloatX = 0f;
                        lstickFloatY = 1f;
                        if (leftStickMode == TouchLayoutSpec.LSTICK_STANDARD) send(act, id, e.getX(i), e.getY(i));
                        if (!lstickSynthDown) {
                            lstickSynthDown = true;
                            sendSynthLeft(MotionEvent.ACTION_DOWN, 0f, 0f);
                        }
                        sendSynthLeft(MotionEvent.ACTION_MOVE, 0f, 1f);
                        if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
                        invalidate();
                        return true;
                    }
                    if (leftStickMode == TouchLayoutSpec.LSTICK_FLOATING) {
                        endLeftStick(false);
                        return true;
                    }
                    lstickId = -1;
                    autoRunHover = false;
                    invalidate();
                }
                if (id == camId) {
                    endCamPointer(false);
                    return true;
                }
                if (ignoredPointers.remove(id)) return true;
                send(act, id, e.getX(i), e.getY(i));
                break;
            }
            case MotionEvent.ACTION_CANCEL:
                releaseSpecialExtras();
                endLeftStick(true);
                endCamPointer(true);
                toggleId = -1;
                ignoredPointers.clear();
                removeCallbacks(longPress);
                send(act, 0, 0, 0);
                break;
            default:
                return true;
        }
        poll();
        return true;
    }

    /** What the controls hold after a touch: a tick for each new press, a redraw when anything changed */
    private void poll() {
        if (!active() || !input) return;
        float s0 = sticks[0], s1 = sticks[1], s2 = sticks[2], s3 = sticks[3];
        Native.touchControlsState(pressed, sticks);
        boolean changed = s0 != sticks[0] || s1 != sticks[1] || s2 != sticks[2] || s3 != sticks[3], tick = false;
        for (int i = 0; i < n; i++) {
            if (pressed[i] != prev[i]) changed = true;
            if ((pressed[i] & ~prev[i]) != 0) tick = true;
            prev[i] = pressed[i];
        }
        if (tick && haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
        if (changed) invalidate();
    }

    // ---- Drawing ----
    private int alpha(float a) { return Math.max(0, Math.min(255, Math.round(255 * a * opacity))); }

    @Override protected void onDraw(Canvas c) {
        if (!available || clean || !visible() && !editing) return;
        float dp = getResources().getDisplayMetrics().density;
        line.setStrokeWidth(Math.max(1.5f, 1.6f * dp));
        if (editing) { drawControls(c); drawEditor(c, dp); return; }
        // The show / hide button (when it is on): a small pad outline, mostly transparent over the game, fainter still while the controls are hidden
        boolean on = active();
        if (button) {
            float ta = on ? 1f : 0.7f;
            fill.setColor(Color.argb(Math.round(255 * 0.15f * ta), 0, 0, 0));
            c.drawCircle(tx, ty, tr, fill);
            line.setColor(Color.argb(Math.round(255 * 0.4f * ta), 255, 255, 255));
            c.drawCircle(tx, ty, tr, line);
            rect.set(tx - tr * 0.6f, ty - tr * 0.3f, tx + tr * 0.6f, ty + tr * 0.35f);
            c.drawRoundRect(rect, tr * 0.3f, tr * 0.3f, line);
            if (!on) c.drawLine(tx - tr * 0.65f, ty + tr * 0.65f, tx + tr * 0.65f, ty - tr * 0.65f, line);
        }
        if (!on) return;
        drawControls(c);
    }

    private void drawControls(Canvas c) {
        for (int i = 0; i < n; i++) {
            boolean held = pressed[i] != 0 || toggleLatched[i] || (turboPtr[i] >= 0 && turboPhase[i]);
            fill.setColor(held ? Color.argb(alpha(0.55f), 255, 255, 255) : Color.argb(alpha(0.35f), 0, 0, 0));
            if (toggleLatched[i]) line.setColor(Color.argb(alpha(1f), 255, 210, 60));
            else if (ctlMode[i] == TouchLayoutSpec.MODE_TURBO) line.setColor(Color.argb(alpha(0.95f), 140, 235, 175));
            else line.setColor(Color.argb(alpha(0.9f), 255, 255, 255));
            if (kind[i] == STICK) drawStick(c, i);
            else if (kind[i] == DPAD) drawDpad(c, i);
            else {
                if (shape[i] == SHAPE_SHOULDER) {
                    rect.set(cx[i] - r[i], cy[i] - r[i] * 0.62f, cx[i] + r[i], cy[i] + r[i] * 0.62f);
                    c.drawRoundRect(rect, r[i] * 0.5f, r[i] * 0.5f, fill);
                    c.drawRoundRect(rect, r[i] * 0.5f, r[i] * 0.5f, line);
                } else {
                    c.drawCircle(cx[i], cy[i], r[i], fill);
                    c.drawCircle(cx[i], cy[i], r[i], line);
                }
                text.setColor(held ? Color.argb(alpha(1f), 0, 0, 0) : Color.argb(alpha(1f), 255, 255, 255));
                text.setTextSize(r[i] * (label[i].length() > 1 ? 0.72f : 0.95f));
                c.drawText(label[i], cx[i], cy[i] - (text.descent() + text.ascent()) / 2, text);
            }
        }
        if (!editing && leftStickMode == TouchLayoutSpec.LSTICK_FLOATING && lstickId >= 0) {
            line.setColor(Color.argb(alpha(0.9f), 255, 255, 255));
            fill.setColor(Color.argb(alpha(0.25f), 0, 0, 0));
            c.drawCircle(lstickAnchorX, lstickAnchorY, lstickFloatR, fill);
            c.drawCircle(lstickAnchorX, lstickAnchorY, lstickFloatR, line);
            float k = lstickFloatR * 0.55f, kx = lstickAnchorX + lstickFloatX * k, ky = lstickAnchorY - lstickFloatY * k;
            fill.setColor(Color.argb(alpha(0.6f), 255, 255, 255));
            c.drawCircle(kx, ky, lstickFloatR * 0.45f, fill);
            c.drawCircle(kx, ky, lstickFloatR * 0.45f, line);
        }
        if (!editing && autoRunLock && lstickId >= 0) {
            float u = unit();
            float lr = 18 * u, lx = lstickAnchorX, ly = lstickAnchorY - lstickFloatR * 1.45f;
            fill.setColor(autoRunHover ? Color.argb(alpha(0.85f), 255, 210, 60) : Color.argb(alpha(0.35f), 0, 0, 0));
            line.setColor(autoRunHover ? Color.argb(alpha(1f), 255, 255, 255) : Color.argb(alpha(0.85f), 255, 210, 60));
            c.drawCircle(lx, ly, lr, fill);
            c.drawCircle(lx, ly, lr, line);
            text.setColor(autoRunHover ? Color.BLACK : Color.argb(alpha(1f), 255, 210, 60));
            text.setTextSize(9 * u);
            c.drawText("LOCK", lx, ly - (text.descent() + text.ascent()) / 2, text);
        }
        if (!editing && autoRunActive) {
            float u = unit();
            float pw = 76 * u, ph = 24 * u;
            float px = 16 * u, py = Math.max(16 * u, getHeight() * 0.36f);
            autoRunPill.set(px, py, px + pw, py + ph);
            fill.setColor(Color.argb(210, 255, 210, 60));
            c.drawRoundRect(autoRunPill, 10 * u, 10 * u, fill);
            text.setColor(Color.BLACK);
            text.setTextSize(11 * u);
            c.drawText("RUN LOCK", autoRunPill.centerX(), autoRunPill.centerY() - (text.descent() + text.ascent()) / 2, text);
        } else {
            autoRunPill.setEmpty();
        }
        if (!editing && rightStickMode == TouchLayoutSpec.RSTICK_FLOATING && camId >= 0) {
            line.setColor(Color.argb(alpha(0.9f), 255, 255, 255));
            fill.setColor(Color.argb(alpha(0.25f), 0, 0, 0));
            c.drawCircle(camAnchorX, camAnchorY, camFloatR, fill);
            c.drawCircle(camAnchorX, camAnchorY, camFloatR, line);
            float k = camFloatR * 0.55f, kx = camAnchorX + camFloatX * k, ky = camAnchorY - camFloatY * k;
            fill.setColor(Color.argb(alpha(0.6f), 255, 255, 255));
            c.drawCircle(kx, ky, camFloatR * 0.45f, fill);
            c.drawCircle(kx, ky, camFloatR * 0.45f, line);
        }
    }

    /** The editor: the picture's outline, each group's frame (the one held filled), the buttons along the top and what to do */
    private void drawEditor(Canvas c, float dp) {
        int w = getWidth(), h = getHeight();
        float u = unit();
        line.setColor(Color.argb(200, 255, 210, 60));
        rect.set(picX * w, picY * h, (picX + picW) * w, (picY + picH) * h);
        if (preview) {
            fill.setColor(dragG == GROUPS ? Color.argb(65, 255, 210, 60) : Color.argb(24, 255, 255, 255));
            c.drawRect(rect, fill);
            text.setTextSize(14 * u);
            text.setColor(Color.argb(140, 255, 255, 255));
            c.drawText("Game Screen (" + (stretch ? "Stretch" : "Fit") + ")", rect.centerX(), rect.centerY(), text);
        } else if (dragG == GROUPS) {
            fill.setColor(Color.argb(50, 255, 210, 60));
            c.drawRect(rect, fill);
        }
        c.drawRect(rect, line);
        for (int g = 0; g < GROUPS; g++) {
            if (gbox[g] == null) continue;
            boolean picked = g == dragG || g == selected;
            line.setColor(picked ? Color.argb(255, 255, 210, 60) : Color.argb(160, 255, 255, 255));
            rect.set(gbox[g]); rect.inset(-4 * u, -4 * u);
            if (picked) { fill.setColor(Color.argb(60, 255, 210, 60)); c.drawRoundRect(rect, 8 * u, 8 * u, fill); }
            c.drawRoundRect(rect, 8 * u, 8 * u, line);
        }
        float bw = 74 * u, bh = 34 * u, gap = 8 * u, x = (w - (TOOL.length * bw + (TOOL.length - 1) * gap)) / 2, y = 14 * u;
        text.setTextSize(15 * u);
        for (int k = 0; k < TOOL.length; k++, x += bw + gap) {
            if (tool[k] == null) tool[k] = new RectF();
            tool[k].set(x, y, x + bw, y + bh);
            boolean cur = k <= 2 && Math.abs(placeY - k * 0.5f) < 0.01f;
            fill.setColor(k == 4 ? Color.argb(230, 255, 210, 60) : cur ? Color.argb(230, 255, 255, 255) : Color.argb(200, 40, 40, 40));
            c.drawRoundRect(tool[k], 8 * u, 8 * u, fill);
            line.setColor(Color.argb(220, 255, 255, 255));
            c.drawRoundRect(tool[k], 8 * u, 8 * u, line);
            text.setColor(k == 4 || cur ? Color.BLACK : Color.WHITE);
            c.drawText(Tx.arr(dev.nxnative.android.R.array.arr_touch_tool)[k], tool[k].centerX(), tool[k].centerY() - (text.descent() + text.ascent()) / 2, text);
        }
        // Row 2: resize (− / +), hide/delete selected, add combo button, restore hidden controls
        int hidCnt = hiddenBaseCount();
        boolean hasSel = selected >= 0 && selected < GROUPS && gbox[selected] != null;
        boolean canHideOrDel = hasSel && (selected >= TouchLayoutSpec.BASE_COUNT || scrLayout.canHideBase(selected));
        String hideLabel = hasSel && selected >= TouchLayoutSpec.BASE_COUNT ? "Del" : "Hide";
        String[] row2 = {"−", "+", hideLabel, "+ Combo", hidCnt > 0 ? "Hidden(" + hidCnt + ")" : "Hidden"};
        boolean[] enabled2 = {hasSel, hasSel, canHideOrDel, scrLayout.canAddExtra(), hidCnt > 0};
        float sy = y + bh + 8 * u, sw = 72 * u, sGap = 6 * u;
        float sx = (w - (sizeTool.length * sw + (sizeTool.length - 1) * sGap)) / 2f;
        for (int k = 0; k < sizeTool.length; k++, sx += sw + sGap) {
            if (sizeTool[k] == null) sizeTool[k] = new RectF();
            sizeTool[k].set(sx, sy, sx + sw, sy + bh);
            boolean activeBtn = enabled2[k];
            fill.setColor(activeBtn ? (k == 3 ? Color.argb(220, 120, 220, 160) : Color.argb(230, 255, 210, 60)) : Color.argb(170, 40, 40, 40));
            c.drawRoundRect(sizeTool[k], 8 * u, 8 * u, fill);
            line.setColor(activeBtn ? Color.argb(230, 255, 255, 255) : Color.argb(120, 255, 255, 255));
            c.drawRoundRect(sizeTool[k], 8 * u, 8 * u, line);
            text.setColor(activeBtn ? Color.BLACK : Color.argb(140, 255, 255, 255));
            text.setTextSize((k <= 1 ? 18 : 13) * u);
            c.drawText(row2[k], sizeTool[k].centerX(), sizeTool[k].centerY() - (text.descent() + text.ascent()) / 2, text);
        }
        text.setTextSize(13 * u);
        text.setColor(Color.argb(230, 255, 255, 255));
        int cur = dragG >= 0 ? dragG : selected;
        String hint = cur >= 0 && cur < GROUPS ? Tx.s(dev.nxnative.android.R.string.game_group_drag_to_move, nameOf(cur), Math.round(gsc[cur] * 100))
                : dragG == GROUPS ? Tx.s(dev.nxnative.android.R.string.game_picture_drag_into_the_black)
                : "Profile: " + profile.name + " — " + Tx.s(dev.nxnative.android.R.string.game_drag_a_control_or_the);
        c.drawText(hint, w / 2f, sy + bh + 20 * u, text);
        if (leftStickMode == TouchLayoutSpec.LSTICK_FLOATING) {
            text.setTextSize(13 * u);
            text.setColor(Color.argb(190, 255, 210, 60));
            c.drawText("Left side: Floating stick", w * 0.25f, h * 0.78f, text);
        }
        if (rightStickMode != TouchLayoutSpec.RSTICK_STANDARD) {
            text.setTextSize(13 * u);
            text.setColor(Color.argb(190, 255, 210, 60));
            c.drawText("Right side: " + TouchLayoutSpec.RSTICK_MODE_NAMES[rightStickMode], w * 0.75f, h * 0.78f, text);
        }
    }

    private void drawStick(Canvas c, int i) {
        float sx = sticks[2 * stick[i]], sy = sticks[2 * stick[i] + 1];
        boolean held = sx != 0 || sy != 0;
        fill.setColor(Color.argb(alpha(0.25f), 0, 0, 0));
        c.drawCircle(cx[i], cy[i], r[i], fill);
        c.drawCircle(cx[i], cy[i], r[i], line);
        float k = r[i] * 0.55f, kx = cx[i] + sx * k, ky = cy[i] - sy * k;
        fill.setColor(held ? Color.argb(alpha(0.6f), 255, 255, 255) : Color.argb(alpha(0.4f), 90, 90, 90));
        c.drawCircle(kx, ky, r[i] * 0.45f, fill);
        c.drawCircle(kx, ky, r[i] * 0.45f, line);
    }

    private void drawDpad(Canvas c, int i) {
        float x = cx[i], y = cy[i], rr = r[i], w = rr * 0.36f;
        fill.setColor(Color.argb(alpha(0.25f), 0, 0, 0));
        c.drawCircle(x, y, rr, fill);
        c.drawCircle(x, y, rr, line);
        long[] dirs = {UP, RIGHT, DOWN, LEFT};
        for (int k = 0; k < 4; k++) {
            boolean held = (pressed[i] & dirs[k]) != 0;
            path.reset();
            // a triangle pointing away from the centre, rotated a quarter turn per direction
            float[] pts = {0, -rr * 0.82f, w, -rr * 0.38f, -w, -rr * 0.38f};
            for (int j = 0; j < 6; j += 2) {
                float px = pts[j], py = pts[j + 1];
                for (int t = 0; t < k; t++) { float q = px; px = -py; py = q; }
                if (j == 0) path.moveTo(x + px, y + py); else path.lineTo(x + px, y + py);
            }
            path.close();
            fill.setColor(held ? Color.argb(alpha(0.9f), 255, 255, 255) : Color.argb(alpha(0.35f), 255, 255, 255));
            c.drawPath(path, fill);
        }
    }

    // ---- Settings: opacity, size and the haptic tick, kept in the app's preferences ----
    /** What a long press on the show / hide button opens: GameActivity's in-game panel (SidePanel), which holds these rows (controlRows) */
    Runnable openSettings;
    private void settings() { if (openSettings != null) openSettings.run(); }

    /** The on-screen controls' rows of the in-game panel: profile/template selector, Auto / On / Off, opacity, size, the haptic tick, the log over the game, Reset and the layout editor; each applies at once */
    void controlRows(Context ctx, LinearLayout box) {
        android.widget.Button profBtn = titleId != null ? new android.widget.Button(ctx) : null;
        if (profBtn != null) box.addView(profBtn);
        RadioGroup mg = new RadioGroup(ctx);
        mg.setOrientation(RadioGroup.HORIZONTAL);
        for (int i = 0; i < MODE_NAMES.length; i++) { RadioButton b = new RadioButton(ctx); b.setId(4000 + i); b.setText(Tx.arr(dev.nxnative.android.R.array.arr_touch_mode)[i]); mg.addView(b); }
        mg.check(4000 + mode);
        mg.setOnCheckedChangeListener((g, id) -> {
            int chosen = id - 4000;
            if (titleId != null) mode(ctx, titleId, chosen); else mode(ctx, chosen);
            setMode(chosen);
        });
        box.addView(mg);
        TextView lsl = new TextView(ctx);
        lsl.setText("Left stick");
        RadioGroup lsg = new RadioGroup(ctx);
        lsg.setOrientation(RadioGroup.HORIZONTAL);
        for (int i = 0; i < TouchLayoutSpec.LSTICK_SHORT_NAMES.length; i++) {
            RadioButton b = new RadioButton(ctx);
            b.setId(4060 + i);
            b.setText(TouchLayoutSpec.LSTICK_SHORT_NAMES[i]);
            lsg.addView(b);
        }
        CheckBox arCb = new CheckBox(ctx);
        arCb.setText("Auto-run lock (drag up)");
        TextView rsl = new TextView(ctx), csl = new TextView(ctx);
        rsl.setText("Right stick");
        RadioGroup rsg = new RadioGroup(ctx);
        rsg.setOrientation(RadioGroup.HORIZONTAL);
        for (int i = 0; i < TouchLayoutSpec.RSTICK_SHORT_NAMES.length; i++) {
            RadioButton b = new RadioButton(ctx);
            b.setId(4050 + i);
            b.setText(TouchLayoutSpec.RSTICK_SHORT_NAMES[i]);
            rsg.addView(b);
        }
        SeekBar cs = new SeekBar(ctx);
        cs.setMax(47);   // 30% .. 500% in 10% steps
        cs.setKeyProgressIncrement(1);
        Runnable camLabel = () -> csl.setText("Camera sensitivity: " + (cs.getProgress() * 10 + 30) + "%");
        Runnable updateCamVis = () -> {
            int vis = rightStickMode == TouchLayoutSpec.RSTICK_TOUCHPAD ? View.VISIBLE : View.GONE;
            csl.setVisibility(vis);
            cs.setVisibility(vis);
        };
        TextView ol = new TextView(ctx), sl = new TextView(ctx);
        SeekBar os = new SeekBar(ctx), ss = new SeekBar(ctx);
        CheckBox hb = new CheckBox(ctx), lb = new CheckBox(ctx), tb = new CheckBox(ctx), tsb = new CheckBox(ctx);
        os.setMax(90); ss.setMax(90);
        os.setKeyProgressIncrement(5); ss.setKeyProgressIncrement(5);   // the D-pad's left / right: 5 % a press
        hb.setText(Tx.s(dev.nxnative.android.R.string.game_vibrate_on_press));
        lb.setText(Tx.s(dev.nxnative.android.R.string.game_show_the_log_over_the)); lb.setChecked(showLog(ctx));
        tb.setText(Tx.s(dev.nxnative.android.R.string.game_show_hide_button_top_centre)); tb.setChecked(button);
        tb.setOnCheckedChangeListener((b, v) -> setToggleButton(v));
        tsb.setText("Game touchscreen"); tsb.setChecked(touchscreen);
        tsb.setOnCheckedChangeListener((b, v) -> { Prefs.touchscreen(ctx, v); setTouchscreen(v); });
        Runnable labels = () -> {
            ol.setText(Tx.s(dev.nxnative.android.R.string.game_opacity_pct, os.getProgress() + 10));
            sl.setText(Tx.s(dev.nxnative.android.R.string.game_size_percent, ss.getProgress() + 60));
            camLabel.run();
        };
        boolean[] syncing = {false};
        Runnable syncUi = () -> {
            syncing[0] = true;
            if (profBtn != null) profBtn.setText("Layout: " + TouchProfiles.label(ctx, titleId));
            lsg.check(4060 + TouchLayoutSpec.clampLeftStickMode(leftStickMode));
            arCb.setChecked(autoRunLock);
            rsg.check(4050 + TouchLayoutSpec.clampRightStickMode(rightStickMode));
            cs.setProgress(Math.max(0, Math.min(47, Math.round((TouchLayoutSpec.clampCameraSens(cameraSens) * 100f - 30f) / 10f))));
            updateCamVis.run();
            os.setProgress(Math.max(0, Math.min(90, Math.round(opacity * 100) - 10)));
            ss.setProgress(Math.max(0, Math.min(90, Math.round(scale * 100) - 60)));
            hb.setChecked(haptics);
            labels.run();
            syncing[0] = false;
        };
        syncUi.run();
        lsg.setOnCheckedChangeListener((g, id) -> {
            if (syncing[0]) return;
            leftStickMode = TouchLayoutSpec.clampLeftStickMode(id - 4060);
            endLeftStick(true);
            relayout();
            save();
            if (profBtn != null) profBtn.setText("Layout: " + TouchProfiles.label(ctx, titleId));
        });
        arCb.setOnCheckedChangeListener((b, v) -> {
            if (syncing[0]) return;
            autoRunLock = v;
            if (!v) cancelAutoRun();
            relayout();
            save();
            if (profBtn != null) profBtn.setText("Layout: " + TouchProfiles.label(ctx, titleId));
        });
        rsg.setOnCheckedChangeListener((g, id) -> {
            if (syncing[0]) return;
            rightStickMode = TouchLayoutSpec.clampRightStickMode(id - 4050);
            endCamPointer(true);
            updateCamVis.run();
            relayout();
            save();
            if (profBtn != null) profBtn.setText("Layout: " + TouchProfiles.label(ctx, titleId));
        });
        cs.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar b, int v, boolean user) {
                camLabel.run();
                if (!user || syncing[0]) return;
                cameraSens = (cs.getProgress() * 10 + 30) / 100f;
                save();
                if (profBtn != null) profBtn.setText("Layout: " + TouchProfiles.label(ctx, titleId));
            }
            @Override public void onStartTrackingTouch(SeekBar b) {}
            @Override public void onStopTrackingTouch(SeekBar b) {}
        });
        if (profBtn != null) {
            profBtn.setOnClickListener(v -> TouchLayoutUi.forInGame(ctx, titleId, this, syncUi));
        }
        SeekBar.OnSeekBarChangeListener live = new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar b, int v, boolean user) {
                labels.run();
                if (!user || syncing[0]) return;
                opacity = (os.getProgress() + 10) / 100f;
                float ns = (ss.getProgress() + 60) / 100f;
                if (ns != scale) { scale = ns; layout(getWidth(), getHeight()); }
                invalidate();
                save();
                if (profBtn != null) profBtn.setText("Layout: " + TouchProfiles.label(ctx, titleId));
            }
            @Override public void onStartTrackingTouch(SeekBar b) {}
            @Override public void onStopTrackingTouch(SeekBar b) {}
        };
        os.setOnSeekBarChangeListener(live);
        ss.setOnSeekBarChangeListener(live);
        hb.setOnCheckedChangeListener((b, v) -> {
            if (syncing[0]) return;
            haptics = v;
            save();
            if (profBtn != null) profBtn.setText("Layout: " + TouchProfiles.label(ctx, titleId));
        });
        lb.setOnCheckedChangeListener((b, v) -> prefs().edit().putBoolean("log", v).commit());
        android.widget.Button reset = new android.widget.Button(ctx);
        reset.setText(Tx.s(dev.nxnative.android.R.string.game_reset_the_controls));
        reset.setOnClickListener(v -> {
            opacity = TouchLayoutSpec.DEFAULT_OPACITY;
            scale = TouchLayoutSpec.DEFAULT_SCALE;
            cameraSens = TouchLayoutSpec.DEFAULT_CAMERA_SENS;
            haptics = true;
            syncUi.run();
            layout(getWidth(), getHeight()); invalidate(); save();
        });   // 60 % opacity, 100 % size, 100 % camera sens, the tick on
        box.addView(lsl); box.addView(lsg); box.addView(arCb);
        box.addView(rsl); box.addView(rsg); box.addView(csl); box.addView(cs);
        box.addView(ol); box.addView(os); box.addView(sl); box.addView(ss); box.addView(hb); box.addView(lb); box.addView(tb); box.addView(tsb); box.addView(reset);
    }

    /** Whether GameActivity keeps the newest log lines over the picture once the game draws (off by default; the settings dialog's last box) */
    static boolean showLog(Context c) { return Prefs.open(c, "touch_controls").getBoolean("log", false); }
    static void showLog(Context c, boolean on) { Prefs.open(c, "touch_controls").edit().putBoolean("log", on).commit(); }

    private void save() {
        syncScreenFromArrays();
        if (titleId != null && fixedProfileId == null && (TouchLayoutSpec.ID_DEFAULT.equals(profile.id) || TouchLayoutSpec.isPreset(profile.id))) {
            profile = TouchProfiles.forkGameToCustom(getContext(), titleId, profile);
            if (prof != null) scrLayout = profile.screenFor(prof, true);
        }
        TouchProfiles.saveProfile(getContext(), profile);
    }
}
