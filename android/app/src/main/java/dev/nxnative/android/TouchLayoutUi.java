package dev.nxnative.android;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Dialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.pm.ActivityInfo;
import android.graphics.Color;
import android.text.InputType;
import android.util.DisplayMetrics;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.SeekBar;
import android.widget.TextView;
import android.widget.Toast;

import java.util.ArrayList;
import java.util.List;

/**
 * UI helpers for selecting, editing, copying, templating and importing/exporting per-game on-screen controller layouts.
 * Used from GameSettings (per-game), MainActivity (Global Default & Templates), and SidePanel/TouchControls (in-game).
 */
final class TouchLayoutUi {
    private TouchLayoutUi() {}

    /** Short value label for a game's Touch layout row in GameSettings. */
    static String gameLabel(Context c, String titleId) {
        return TouchProfiles.label(c, titleId);
    }

    /** Game settings › Touch layout dialog for a specific game. */
    static void forGame(Activity a, Game g, Runnable done) {
        String tid = g.titleId;
        String active = TouchProfiles.label(a, tid);
        List<String> labels = new ArrayList<>();
        List<Runnable> actions = new ArrayList<>();

        TouchLayoutSpec.Profile cur = TouchProfiles.loadForGame(a, tid);
        labels.add("Left stick: " + TouchLayoutSpec.LSTICK_MODE_NAMES[cur.leftStickMode]);
        actions.add(() -> pickLeftStickMode(a, tid, cur, done));

        labels.add("Auto-run lock: " + (cur.autoRunLock ? "On" : "Off"));
        actions.add(() -> {
            cur.autoRunLock = !cur.autoRunLock;
            saveAdjustedProfile(a, tid, cur);
            Toast.makeText(a, "Auto-run lock " + (cur.autoRunLock ? "enabled" : "disabled"), Toast.LENGTH_SHORT).show();
            if (done != null) done.run();
        });

        labels.add("Right stick: " + TouchLayoutSpec.RSTICK_MODE_NAMES[cur.rightStickMode]);
        actions.add(() -> pickRightStickMode(a, tid, cur, done));

        if (cur.rightStickMode == TouchLayoutSpec.RSTICK_TOUCHPAD) {
            labels.add("Camera sensitivity: " + Math.round(cur.cameraSens * 100) + "%");
            actions.add(() -> editCameraSens(a, tid, cur, done));
        }

        labels.add("Edit layout visually (Preview)");
        actions.add(() -> openGamePreview(a, tid, () -> { if (done != null) done.run(); }));

        labels.add("Select layout / template...");
        actions.add(() -> pickProfileDialog(a, tid, () -> { if (done != null) done.run(); }));

        labels.add("Copy layout from another game...");
        actions.add(() -> copyFromGameDialog(a, tid, () -> { if (done != null) done.run(); }));

        labels.add("Save current layout as template...");
        actions.add(() -> promptSaveAsTemplate(a, TouchProfiles.loadForGame(a, tid), tid, () -> {
            if (done != null) done.run();
        }));

        labels.add("Manage user templates...");
        actions.add(() -> manageTemplatesDialog(a, () -> { if (done != null) done.run(); }));

        labels.add("Export layout JSON (copy)");
        actions.add(() -> copyJsonToClipboard(a, TouchProfiles.loadForGame(a, tid)));

        labels.add("Import layout JSON as custom");
        actions.add(() -> importJsonDialog(a, json -> {
            TouchLayoutSpec.Profile p = TouchLayoutSpec.fromJson(json, TouchLayoutSpec.gameProfileId(tid), "Custom");
            TouchProfiles.forkGameToCustom(a, tid, p);
            Toast.makeText(a, "Imported custom layout for " + g.name, Toast.LENGTH_SHORT).show();
            if (done != null) done.run();
        }));

        if (TouchProfiles.hasOwnLayout(a, tid)) {
            labels.add("Reset to Default (Global)");
            actions.add(() -> {
                TouchProfiles.clearGameCustom(a, tid);
                Toast.makeText(a, "Reset to Default (Global)", Toast.LENGTH_SHORT).show();
                if (done != null) done.run();
            });
        }

        new PadFocus.Builder(a)
                .setTitle("Touch layout · " + g.name + "\nActive: " + active)
                .setItems(labels.toArray(new CharSequence[0]), (d, which) -> actions.get(which).run())
                .setNegativeButton("Close", null)
                .show();
    }

    /** MainActivity › Settings › Controls › Touch layout & templates dialog. */
    static void forGlobalSettings(Activity a, Runnable done) {
        List<String> labels = new ArrayList<>();
        List<Runnable> actions = new ArrayList<>();

        TouchLayoutSpec.Profile defProf = TouchProfiles.loadDefault(a);
        labels.add("Default left stick: " + TouchLayoutSpec.LSTICK_MODE_NAMES[defProf.leftStickMode]);
        actions.add(() -> pickLeftStickMode(a, null, defProf, done));

        labels.add("Default right stick: " + TouchLayoutSpec.RSTICK_MODE_NAMES[defProf.rightStickMode]);
        actions.add(() -> pickRightStickMode(a, null, defProf, done));

        labels.add("Edit Global Default layout (Preview)");
        actions.add(() -> openPreviewEditor(a, null, TouchLayoutSpec.ID_DEFAULT, 16f / 9f, false, PictureFit.SIZE_MAX, true, done));

        labels.add("Create new template...");
        actions.add(() -> promptSaveAsTemplate(a, TouchProfiles.loadDefault(a), null, () -> {
            if (done != null) done.run();
        }));

        labels.add("Manage templates...");
        actions.add(() -> manageTemplatesDialog(a, done));

        labels.add("Import template from JSON...");
        actions.add(() -> importJsonDialog(a, json -> {
            TouchLayoutSpec.Profile parsed = TouchLayoutSpec.fromJson(json, "", "Imported");
            TouchLayoutSpec.Profile created = TouchProfiles.createTemplate(a, parsed.name, parsed);
            Toast.makeText(a, "Imported template \"" + created.name + "\"", Toast.LENGTH_SHORT).show();
            if (done != null) done.run();
        }));

        labels.add("Export Global Default JSON (copy)");
        actions.add(() -> copyJsonToClipboard(a, TouchProfiles.loadDefault(a)));

        labels.add("Reset Global Default layout");
        actions.add(() -> new PadFocus.Builder(a)
                .setTitle("Reset Global Default layout?")
                .setMessage("Resets global button positions, sizes, hidden controls and extra buttons. Per-game custom layouts and templates are kept.")
                .setPositiveButton("Reset", (d, w) -> {
                    TouchProfiles.resetDefaultLayout(a);
                    Toast.makeText(a, "Global Default layout reset", Toast.LENGTH_SHORT).show();
                    if (done != null) done.run();
                })
                .setNegativeButton("Cancel", null)
                .show());

        new PadFocus.Builder(a)
                .setTitle("Touch layout & templates")
                .setItems(labels.toArray(new CharSequence[0]), (d, which) -> actions.get(which).run())
                .setNegativeButton("Close", null)
                .show();
    }

    /** In-game SidePanel › Layout profile manager. Applies live without restarting the game. */
    static void forInGame(Context ctx, String titleId, TouchControls tc, Runnable refreshLabel) {
        String active = TouchProfiles.label(ctx, titleId);
        List<String> labels = new ArrayList<>();
        List<Runnable> actions = new ArrayList<>();

        labels.add("Edit layout visually");
        actions.add(tc::startEditLayout);

        labels.add("Switch layout / template...");
        actions.add(() -> pickProfileDialog(ctx, titleId, () -> {
            tc.reloadProfile();
            if (refreshLabel != null) refreshLabel.run();
        }));

        labels.add("Copy layout from another game...");
        actions.add(() -> copyFromGameDialog(ctx, titleId, () -> {
            tc.reloadProfile();
            if (refreshLabel != null) refreshLabel.run();
        }));

        labels.add("Save current layout as template...");
        actions.add(() -> promptSaveAsTemplate(ctx, tc.currentProfile(), titleId, () -> {
            tc.reloadProfile();
            if (refreshLabel != null) refreshLabel.run();
        }));

        labels.add("Export current layout JSON (copy)");
        actions.add(() -> copyJsonToClipboard(ctx, tc.currentProfile()));

        labels.add("Import layout JSON as custom");
        actions.add(() -> importJsonDialog(ctx, json -> {
            TouchLayoutSpec.Profile p = TouchLayoutSpec.fromJson(json, TouchLayoutSpec.gameProfileId(titleId), "Custom");
            TouchProfiles.forkGameToCustom(ctx, titleId, p);
            tc.reloadProfile();
            if (refreshLabel != null) refreshLabel.run();
            Toast.makeText(ctx, "Imported custom layout", Toast.LENGTH_SHORT).show();
        }));

        if (TouchProfiles.hasOwnLayout(ctx, titleId)) {
            labels.add("Reset to Default (Global)");
            actions.add(() -> {
                TouchProfiles.clearGameCustom(ctx, titleId);
                tc.reloadProfile();
                if (refreshLabel != null) refreshLabel.run();
                Toast.makeText(ctx, "Switched back to Default (Global)", Toast.LENGTH_SHORT).show();
            });
        }

        new AlertDialog.Builder(ctx)
                .setTitle("Touch layout\nActive: " + active)
                .setItems(labels.toArray(new CharSequence[0]), (d, which) -> actions.get(which).run())
                .setNegativeButton("Close", null)
                .show();
    }

    private static void saveAdjustedProfile(Context ctx, String titleId, TouchLayoutSpec.Profile p) {
        if (titleId != null && (TouchLayoutSpec.ID_DEFAULT.equals(p.id) || TouchLayoutSpec.isPreset(p.id))) {
            TouchProfiles.forkGameToCustom(ctx, titleId, p);
        } else {
            TouchProfiles.saveProfile(ctx, p);
        }
    }

    private static void pickLeftStickMode(Activity a, String titleId, TouchLayoutSpec.Profile p, Runnable done) {
        new PadFocus.Builder(a)
                .setTitle("Left stick mode")
                .setSingleChoiceItems(TouchLayoutSpec.LSTICK_MODE_NAMES, p.leftStickMode, (d, which) -> {
                    p.leftStickMode = TouchLayoutSpec.clampLeftStickMode(which);
                    saveAdjustedProfile(a, titleId, p);
                    d.dismiss();
                    if (done != null) done.run();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void pickRightStickMode(Activity a, String titleId, TouchLayoutSpec.Profile p, Runnable done) {
        new PadFocus.Builder(a)
                .setTitle("Right stick mode")
                .setSingleChoiceItems(TouchLayoutSpec.RSTICK_MODE_NAMES, p.rightStickMode, (d, which) -> {
                    p.rightStickMode = TouchLayoutSpec.clampRightStickMode(which);
                    saveAdjustedProfile(a, titleId, p);
                    d.dismiss();
                    if (done != null) done.run();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void editCameraSens(Activity a, String titleId, TouchLayoutSpec.Profile p, Runnable done) {
        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(16 * a.getResources().getDisplayMetrics().density);
        box.setPadding(pad, pad / 2, pad, pad / 2);
        TextView label = new TextView(a);
        SeekBar bar = new SeekBar(a);
        bar.setMax(47);
        bar.setProgress(Math.max(0, Math.min(47, Math.round((TouchLayoutSpec.clampCameraSens(p.cameraSens) * 100f - 30f) / 10f))));
        Runnable updateLabel = () -> label.setText("Sensitivity: " + (bar.getProgress() * 10 + 30) + "%");
        updateLabel.run();
        bar.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar s, int progress, boolean fromUser) { updateLabel.run(); }
            @Override public void onStartTrackingTouch(SeekBar s) {}
            @Override public void onStopTrackingTouch(SeekBar s) {}
        });
        box.addView(label);
        box.addView(bar);
        new PadFocus.Builder(a)
                .setTitle("Camera sensitivity")
                .setView(box)
                .setPositiveButton("Save", (d, w) -> {
                    p.cameraSens = (bar.getProgress() * 10 + 30) / 100f;
                    saveAdjustedProfile(a, titleId, p);
                    if (done != null) done.run();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void pickProfileDialog(Context ctx, String titleId, Runnable after) {
        String curRef = TouchProfiles.assignmentRef(ctx, titleId);
        List<String> refs = new ArrayList<>();
        List<String> names = new ArrayList<>();

        refs.add(TouchLayoutSpec.ID_DEFAULT);
        names.add("Default (Global)");

        refs.add("custom");
        names.add("Custom (this game)");

        for (TouchLayoutSpec.Profile pr : TouchLayoutSpec.builtInPresets()) {
            refs.add(pr.id);
            names.add("Preset: " + pr.name);
        }
        for (TouchLayoutSpec.Profile tp : TouchProfiles.listTemplates(ctx)) {
            refs.add(tp.id);
            names.add("Template: " + tp.name);
        }

        int checked = refs.indexOf(curRef);
        if (checked < 0) checked = 0;
        new AlertDialog.Builder(ctx)
                .setTitle("Choose controller layout")
                .setSingleChoiceItems(names.toArray(new CharSequence[0]), checked, (d, which) -> {
                    TouchProfiles.assign(ctx, titleId, refs.get(which));
                    d.dismiss();
                    if (after != null) after.run();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void copyFromGameDialog(Context ctx, String targetTitleId, Runnable after) {
        List<Game> all = Game.load(ctx);
        String targetNorm = TouchLayoutSpec.normTitle(targetTitleId);
        List<Game> others = new ArrayList<>();
        List<String> names = new ArrayList<>();
        for (Game g : all) {
            if (TouchLayoutSpec.normTitle(g.titleId).equals(targetNorm)) continue;
            others.add(g);
            names.add(g.name + " (" + TouchProfiles.label(ctx, g.titleId) + ")");
        }
        if (others.isEmpty()) {
            Toast.makeText(ctx, "No other games found to copy from", Toast.LENGTH_SHORT).show();
            return;
        }
        new AlertDialog.Builder(ctx)
                .setTitle("Copy layout from game")
                .setItems(names.toArray(new CharSequence[0]), (d, which) -> {
                    Game src = others.get(which);
                    TouchProfiles.copyGameLayout(ctx, src.titleId, targetTitleId);
                    Toast.makeText(ctx, "Copied layout from " + src.name, Toast.LENGTH_SHORT).show();
                    if (after != null) after.run();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void promptSaveAsTemplate(Context ctx, TouchLayoutSpec.Profile source, String assignTitleId, Runnable after) {
        EditText et = new EditText(ctx);
        et.setInputType(InputType.TYPE_CLASS_TEXT);
        et.setHint("e.g. Action / Shooter");
        if (source != null && source.name != null && !source.name.isEmpty() && !"Default".equals(source.name) && !"Custom".equals(source.name)) {
            et.setText(source.name + " (copy)");
            et.setSelectAllOnFocus(true);
        }
        new AlertDialog.Builder(ctx)
                .setTitle("Save as template")
                .setView(et)
                .setPositiveButton("Save", (d, w) -> {
                    String n = et.getText().toString().trim();
                    if (n.isEmpty()) n = "My Template";
                    TouchLayoutSpec.Profile created = TouchProfiles.createTemplate(ctx, n, source);
                    if (assignTitleId != null) TouchProfiles.assign(ctx, assignTitleId, created.id);
                    Toast.makeText(ctx, "Saved template \"" + created.name + "\"", Toast.LENGTH_SHORT).show();
                    if (after != null) after.run();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void manageTemplatesDialog(Context ctx, Runnable done) {
        List<TouchLayoutSpec.Profile> tpls = TouchProfiles.listTemplates(ctx);
        List<TouchLayoutSpec.Profile> presets = TouchLayoutSpec.builtInPresets();
        List<TouchLayoutSpec.Profile> all = new ArrayList<>();
        List<String> names = new ArrayList<>();
        for (TouchLayoutSpec.Profile t : tpls) {
            all.add(t);
            names.add("Template: " + t.name);
        }
        for (TouchLayoutSpec.Profile p : presets) {
            all.add(p);
            names.add("Preset (built-in): " + p.name);
        }
        new AlertDialog.Builder(ctx)
                .setTitle("Manage templates")
                .setItems(names.toArray(new CharSequence[0]), (d, which) -> templateActionsDialog(ctx, all.get(which), done))
                .setPositiveButton("New template", (d, w) -> promptSaveAsTemplate(ctx, TouchProfiles.loadDefault(ctx), null, done))
                .setNegativeButton("Close", null)
                .show();
    }

    private static void templateActionsDialog(Context ctx, TouchLayoutSpec.Profile p, Runnable done) {
        boolean builtIn = TouchLayoutSpec.isPreset(p.id);
        List<String> actionsLbl = new ArrayList<>();
        List<Runnable> run = new ArrayList<>();

        if (!builtIn && ctx instanceof Activity) {
            actionsLbl.add("Edit layout visually");
            run.add(() -> openPreviewEditor((Activity) ctx, null, p.id, 16f / 9f, false, PictureFit.SIZE_MAX, true, done));
        }
        if (!builtIn) {
            actionsLbl.add("Rename");
            run.add(() -> promptRenameTemplate(ctx, p, done));
        }
        actionsLbl.add("Duplicate as new template...");
        run.add(() -> promptSaveAsTemplate(ctx, p, null, done));

        actionsLbl.add("Export JSON (copy)");
        run.add(() -> copyJsonToClipboard(ctx, p));

        if (!builtIn) {
            actionsLbl.add("Delete template");
            run.add(() -> new AlertDialog.Builder(ctx)
                    .setTitle("Delete \"" + p.name + "\"?")
                    .setMessage("Games using this template will revert to Default (Global).")
                    .setPositiveButton("Delete", (d2, w2) -> {
                        TouchProfiles.deleteTemplate(ctx, p.id);
                        Toast.makeText(ctx, "Deleted \"" + p.name + "\"", Toast.LENGTH_SHORT).show();
                        if (done != null) done.run();
                    })
                    .setNegativeButton("Cancel", null)
                    .show());
        }

        new AlertDialog.Builder(ctx)
                .setTitle(p.name)
                .setItems(actionsLbl.toArray(new CharSequence[0]), (d, which) -> run.get(which).run())
                .setNegativeButton("Back", (d, w) -> manageTemplatesDialog(ctx, done))
                .show();
    }

    private static void promptRenameTemplate(Context ctx, TouchLayoutSpec.Profile p, Runnable done) {
        EditText et = new EditText(ctx);
        et.setInputType(InputType.TYPE_CLASS_TEXT);
        et.setText(p.name);
        et.setSelectAllOnFocus(true);
        new AlertDialog.Builder(ctx)
                .setTitle("Rename template")
                .setView(et)
                .setPositiveButton("Save", (d, w) -> {
                    String n = et.getText().toString().trim();
                    if (!n.isEmpty()) {
                        TouchProfiles.renameTemplate(ctx, p.id, n);
                        if (done != null) done.run();
                    }
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void copyJsonToClipboard(Context ctx, TouchLayoutSpec.Profile p) {
        String json = TouchLayoutSpec.toJson(p);
        ClipboardManager cm = ctx.getSystemService(ClipboardManager.class);
        if (cm != null) cm.setPrimaryClip(ClipData.newPlainText("Polar Touch Layout", json));
        Toast.makeText(ctx, "Copied layout JSON to clipboard", Toast.LENGTH_SHORT).show();
    }

    private interface JsonConsumer { void accept(String json); }

    private static void importJsonDialog(Context ctx, JsonConsumer consumer) {
        EditText et = new EditText(ctx);
        et.setHint("Paste layout JSON here");
        et.setMinLines(3);
        ClipboardManager cm = ctx.getSystemService(ClipboardManager.class);
        if (cm != null && cm.hasPrimaryClip()) {
            ClipData clip = cm.getPrimaryClip();
            if (clip != null && clip.getItemCount() > 0) {
                CharSequence t = clip.getItemAt(0).coerceToText(ctx);
                if (t != null && t.toString().trim().startsWith("{")) et.setText(t.toString().trim());
            }
        }
        new AlertDialog.Builder(ctx)
                .setTitle("Import layout JSON")
                .setView(et)
                .setPositiveButton("Import", (d, w) -> {
                    try {
                        consumer.accept(et.getText().toString());
                    } catch (RuntimeException ex) {
                        Toast.makeText(ctx, "Invalid JSON: " + ex.getMessage(), Toast.LENGTH_LONG).show();
                    }
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    /** Opens GameSettings visual preview matching the game's display/aspect/orientation settings. */
    static void openGamePreview(Activity a, String titleId, Runnable onClosed) {
        float aspect = parseAspect(Prefs.aspect(a, titleId));
        boolean stretch = Prefs.stretch(a, titleId);
        int picSize = Prefs.pictureSize(a, titleId);
        boolean autoRotate = Prefs.rotationAuto(a, titleId);
        openPreviewEditor(a, titleId, null, aspect, stretch, picSize, autoRotate, onClosed);
    }

    private static float parseAspect(String raw) {
        if (raw == null || raw.isEmpty()) return 16f / 9f;
        int colon = raw.indexOf(':');
        if (colon > 0 && colon + 1 < raw.length()) {
            try {
                float w = Float.parseFloat(raw.substring(0, colon).trim());
                float h = Float.parseFloat(raw.substring(colon + 1).trim());
                if (w > 0 && h > 0) return w / h;
            } catch (NumberFormatException ignored) {}
        }
        return 16f / 9f;
    }

    /** Fullscreen visual TouchControls editor dialog launched from Launcher without starting the native host. */
    static void openPreviewEditor(Activity a, String titleId, String fixedProfileId,
                                  float aspect, boolean stretch, int pictureSize, boolean autoRotate, Runnable onClosed) {
        DisplayMetrics dm = a.getResources().getDisplayMetrics();
        boolean lockLandscape = GameOrientation.fixedLandscape(dm.widthPixels, dm.heightPixels, dm.density, autoRotate);
        int prevOrient = a.getRequestedOrientation();
        if (lockLandscape) a.setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);

        Dialog dlg = new Dialog(a, android.R.style.Theme_DeviceDefault_NoActionBar_Fullscreen);
        Window w = dlg.getWindow();
        if (w != null) {
            w.setFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN, WindowManager.LayoutParams.FLAG_FULLSCREEN);
        }

        FrameLayout root = new FrameLayout(a);
        root.setBackgroundColor(Color.BLACK);
        TouchControls tc = new TouchControls(a, false);
        tc.setPreviewMode(true);
        if (titleId != null) tc.setTitleId(titleId);
        if (fixedProfileId != null) tc.setPreviewProfileId(fixedProfileId);
        tc.setAspect(aspect);
        tc.setPicture(stretch, pictureSize);
        tc.setMode(TouchControls.MODE_ON);
        tc.onEditEnd = () -> {
            if (dlg.isShowing()) dlg.dismiss();
        };
        tc.addOnLayoutChangeListener(new View.OnLayoutChangeListener() {
            @Override public void onLayoutChange(View v, int l, int t, int r, int b, int ol, int ot, int or, int ob) {
                if (r - l > 0 && b - t > 0) {
                    tc.removeOnLayoutChangeListener(this);
                    tc.post(tc::startEditLayout);
                }
            }
        });

        root.addView(tc, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        dlg.setContentView(root);
        dlg.setOnDismissListener(di -> {
            a.setRequestedOrientation(prevOrient);
            if (onClosed != null) onClosed.run();
        });
        dlg.show();
    }
}
