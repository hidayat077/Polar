package dev.nxnative.android;

import android.content.Context;
import android.content.SharedPreferences;
import android.view.View;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.TextView;

import java.util.List;

/**
 * Built-in ZeroFG 1.3 frame generation settings. Shaders are compiled into the host library
 * (no external Lossless.dll or manual picker). The launcher passes DM_FG, DM_FG_MULT,
 * DM_FG_TARGET and DM_FG_BACKEND at start and pushes live changes via Native.frameGenSet.
 */
final class FrameGen {
    private FrameGen() {}

    static final int[] MULTS = {2, 3, 4}, TARGETS = {0, 60, 90, 120}, BACKENDS = {0, 1};
    static final int BACKEND_AUTO = 0, BACKEND_COMPAT = 1;

    private static SharedPreferences prefs(Context c) {
        SharedPreferences p = Prefs.of(c);
        if (!p.contains("fg_on") && !p.contains("fg_mult") && !p.contains("fg_target")
                && (p.contains("lsfg") || p.contains("lsfg_mult") || p.contains("lsfg_target"))) {
            SharedPreferences.Editor e = p.edit();
            if (p.contains("lsfg")) e.putBoolean("fg_on", p.getBoolean("lsfg", false));
            if (p.contains("lsfg_mult")) e.putInt("fg_mult", p.getInt("lsfg_mult", 2));
            if (p.contains("lsfg_target")) e.putInt("fg_target", p.getInt("lsfg_target", 0));
            e.apply();
        }
        return p;
    }

    static boolean on(Context c) { return prefs(c).getBoolean("fg_on", false); }

    static int multiplier(Context c) {
        int v = prefs(c).getInt("fg_mult", 2);
        return v < 2 ? 2 : Math.min(v, 4);
    }

    static int target(Context c) {
        int v = prefs(c).getInt("fg_target", 0);
        return Math.max(v, 0);
    }

    /** 0 = auto (modern with compat fallback), 1 = compat (portable backend). */
    static int backend(Context c) { return prefs(c).getInt("fg_backend", BACKEND_AUTO) == BACKEND_COMPAT ? BACKEND_COMPAT : BACKEND_AUTO; }

    private static String backendName(Context c) { return backend(c) == BACKEND_COMPAT ? "compat" : "auto"; }

    static String logNote(Context c) {
        return BuildConfig.NX_ZEROFG ? "ZeroFG 1.3 (built-in, backend " + backendName(c) + ")" : "not in this build (built without NX_ZEROFG)";
    }

    /** The host's switches for a run (env.txt lines come after these and win). */
    static void env(Context c, List<String> env) {
        env.add("DM_FG=" + (on(c) ? 1 : 0));
        env.add("DM_FG_MULT=" + multiplier(c));
        env.add("DM_FG_TARGET=" + target(c));
        env.add("DM_FG_BACKEND=" + backendName(c));
    }

    private static RadioGroup choice(Context c, int[] values, int current, String[] labels, java.util.function.IntConsumer pick) {
        RadioGroup g = new RadioGroup(c);
        g.setOrientation(LinearLayout.HORIZONTAL);
        for (int i = 0; i < values.length; i++) {
            RadioButton b = new RadioButton(c);
            b.setText(labels[i]);
            b.setId(1000 + i);
            g.addView(b);
            if (values[i] == current) b.setChecked(true);
        }
        g.setOnCheckedChangeListener((gr, id) -> pick.accept(values[id - 1000]));
        return g;
    }

    /**
     * Adds the frame generation settings rows (main screen dialog and in-game panel).
     * Pass status == null when no live status line is needed; otherwise returns the status TextView.
     */
    static TextView rows(Context c, LinearLayout box, String status, Runnable apply) {
        TextView head = new TextView(c);
        head.setText(Tx.s(R.string.game_frame_generation_zerofg_title));
        head.setPadding(0, 24, 0, 0);
        box.addView(head);
        if (!BuildConfig.NX_ZEROFG) {
            TextView t = new TextView(c);
            t.setText(Tx.s(R.string.game_not_in_this_build_built));
            box.addView(t);
            return null;
        }
        LinearLayout opts = new LinearLayout(c), fixed = new LinearLayout(c);
        opts.setOrientation(LinearLayout.VERTICAL);
        fixed.setOrientation(LinearLayout.VERTICAL);
        Runnable vis = () -> {
            opts.setVisibility(on(c) ? View.VISIBLE : View.GONE);
            fixed.setVisibility(target(c) == 0 ? View.VISIBLE : View.GONE);
        };
        CheckBox toggle = new CheckBox(c);
        toggle.setText(Tx.s(R.string.game_frame_generation_zerofg));
        toggle.setChecked(on(c));
        toggle.setOnCheckedChangeListener((b, v) -> {
            prefs(c).edit().putBoolean("fg_on", v).commit();
            vis.run();
            apply.run();
        });
        box.addView(toggle);
        TextView st = null;
        if (status != null) {
            st = new TextView(c);
            st.setText(status);
            st.setTextSize(12);
            box.addView(st);
        }
        TextView lTarget = new TextView(c);
        lTarget.setText(Tx.s(R.string.game_target_frame_rate));
        opts.addView(lTarget);
        opts.addView(choice(c, TARGETS, target(c), new String[]{Tx.s(R.string.game_fixed), "60", "90", "120"}, v -> {
            prefs(c).edit().putInt("fg_target", v).commit();
            vis.run();
            apply.run();
        }));
        TextView lMult = new TextView(c);
        lMult.setText(Tx.s(R.string.game_frames_per_game_frame));
        fixed.addView(lMult);
        fixed.addView(choice(c, MULTS, multiplier(c), new String[]{"2x", "3x", "4x"}, v -> {
            prefs(c).edit().putInt("fg_mult", v).commit();
            apply.run();
        }));
        opts.addView(fixed);
        TextView lBackend = new TextView(c);
        lBackend.setText(Tx.s(R.string.game_fg_backend));
        opts.addView(lBackend);
        opts.addView(choice(c, BACKENDS, backend(c), new String[]{Tx.s(R.string.game_fg_backend_auto), Tx.s(R.string.game_fg_backend_compat)}, v -> {
            prefs(c).edit().putInt("fg_backend", v).commit();
            apply.run();
        }));
        TextView note = new TextView(c);
        note.setText(Tx.s(R.string.game_frame_generation_zerofg_note));
        note.setTextSize(12);
        opts.addView(note);
        box.addView(opts);
        vis.run();
        return st;
    }

    static void push(Context c) { Native.frameGenSet(on(c), multiplier(c), target(c), backend(c)); }
}
