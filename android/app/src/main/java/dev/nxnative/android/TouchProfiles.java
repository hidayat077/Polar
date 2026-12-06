package dev.nxnative.android;

import android.content.Context;
import android.content.SharedPreferences;

import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * SharedPreferences-backed store for per-game controller layouts, named user templates, built-in presets, and the
 * legacy Global Default layout (preserving pre-existing ctl<g>@<screen> and picture@<screen> keys across updates).
 * Uses Prefs.open(..., "touch_controls") (MODE_MULTI_PROCESS) and synchronous commit() so GameActivity (:game) and
 * the launcher see changes immediately.
 */
final class TouchProfiles {
    private TouchProfiles() {}

    static final String PREFS_FILE = "touch_controls";
    private static final String KEY_TPL_IDS = "tpl_ids";
    private static final String KEY_TPL_DATA = "tpl_data_";
    private static final String KEY_GAME_ASSIGN = "layout";       // stored as layout@<TITLE_ID>
    private static final String KEY_GAME_DATA = "game_layout";    // stored as game_layout@<TITLE_ID>
    private static final String KEY_DEF_HIDDEN = "def_hidden";    // stored as def_hidden@<screen>
    private static final String KEY_DEF_EXTRAS = "def_extras";    // stored as def_extras@<screen>

    static SharedPreferences prefs(Context c) { return Prefs.open(c, PREFS_FILE); }

    /** Raw assignment string for titleId: "default", "custom", "tpl:<slug>", or "preset:<slug>". */
    static String assignmentRef(Context c, String titleId) {
        String tid = TouchLayoutSpec.normTitle(titleId);
        if (tid.isEmpty()) return TouchLayoutSpec.ID_DEFAULT;
        String v = prefs(c).getString(Prefs.gameKey(KEY_GAME_ASSIGN, tid), TouchLayoutSpec.ID_DEFAULT);
        if (v == null || v.isEmpty()) return TouchLayoutSpec.ID_DEFAULT;
        if ("custom".equals(v)) return "custom";
        if (v.startsWith(TouchLayoutSpec.PREFIX_PRESET) && TouchLayoutSpec.findPreset(v) != null) return v;
        if (v.startsWith(TouchLayoutSpec.PREFIX_TEMPLATE) && hasTemplate(c, v)) return v;
        return TouchLayoutSpec.ID_DEFAULT;
    }

    /** Assigns a game to "default", "custom", "tpl:<slug>", or "preset:<slug>". Passing null resets to "default". */
    static void assign(Context c, String titleId, String ref) {
        String tid = TouchLayoutSpec.normTitle(titleId);
        if (tid.isEmpty()) return;
        SharedPreferences.Editor e = prefs(c).edit();
        if (ref == null || ref.isEmpty() || TouchLayoutSpec.ID_DEFAULT.equals(ref)) {
            e.remove(Prefs.gameKey(KEY_GAME_ASSIGN, tid));
        } else {
            e.putString(Prefs.gameKey(KEY_GAME_ASSIGN, tid), ref);
            if ("custom".equals(ref)) {
                String gk = Prefs.gameKey(KEY_GAME_DATA, tid);
                if (!prefs(c).contains(gk)) {
                    TouchLayoutSpec.Profile base = loadDefault(c).copyWith(TouchLayoutSpec.gameProfileId(tid), tid);
                    e.putString(gk, TouchLayoutSpec.toJson(base));
                }
            }
        }
        e.commit();
    }

    /** True when the game has its own non-default assignment or saved custom layout. */
    static boolean hasOwnLayout(Context c, String titleId) {
        return !TouchLayoutSpec.ID_DEFAULT.equals(assignmentRef(c, titleId));
    }

    /** Resolves the effective Profile ID ("default", "game:<TITLE_ID>", "tpl:<id>", or "preset:<id>"). */
    static String resolvedProfileId(Context c, String titleId) {
        String ref = assignmentRef(c, titleId);
        if ("custom".equals(ref)) return TouchLayoutSpec.gameProfileId(titleId);
        return ref;
    }

    /** Loads the effective Profile currently active for titleId (null/empty = Global Default). */
    static TouchLayoutSpec.Profile loadForGame(Context c, String titleId) {
        return loadById(c, resolvedProfileId(c, titleId));
    }

    /** Loads a profile by ID ("default", "game:<TID>", "tpl:<id>", "preset:<id>"). Falls back to Default if missing. */
    static TouchLayoutSpec.Profile loadById(Context c, String profileId) {
        if (profileId == null || TouchLayoutSpec.ID_DEFAULT.equals(profileId)) return loadDefault(c);
        if (profileId.startsWith(TouchLayoutSpec.PREFIX_PRESET)) {
            TouchLayoutSpec.Profile pr = TouchLayoutSpec.findPreset(profileId);
            return pr != null ? pr.copyWith(pr.id, pr.name) : loadDefault(c);
        }
        if (profileId.startsWith(TouchLayoutSpec.PREFIX_TEMPLATE)) {
            String slug = profileId.substring(TouchLayoutSpec.PREFIX_TEMPLATE.length());
            String json = prefs(c).getString(KEY_TPL_DATA + slug, null);
            if (json != null) {
                try { return TouchLayoutSpec.fromJson(json, profileId, slug); }
                catch (RuntimeException ignored) {}
            }
            return loadDefault(c);
        }
        if (profileId.startsWith(TouchLayoutSpec.PREFIX_GAME)) {
            String tid = profileId.substring(TouchLayoutSpec.PREFIX_GAME.length());
            String json = prefs(c).getString(Prefs.gameKey(KEY_GAME_DATA, tid), null);
            if (json != null) {
                try { return TouchLayoutSpec.fromJson(json, profileId, "Custom"); }
                catch (RuntimeException ignored) {}
            }
            return loadDefault(c).copyWith(profileId, "Custom");
        }
        return loadDefault(c);
    }

    /** Loads the Global Default profile from legacy TouchControls keys plus v2 hidden/extras extension keys. */
    static TouchLayoutSpec.Profile loadDefault(Context c) {
        SharedPreferences p = prefs(c);
        TouchLayoutSpec.Profile out = new TouchLayoutSpec.Profile(TouchLayoutSpec.ID_DEFAULT, "Default");
        out.opacity = TouchLayoutSpec.clampOpacity(p.getFloat("opacity", TouchLayoutSpec.DEFAULT_OPACITY));
        out.scale = TouchLayoutSpec.clampScale(p.getFloat("scale", TouchLayoutSpec.DEFAULT_SCALE));
        out.haptics = p.getBoolean("haptics", true);
        out.leftStickMode = TouchLayoutSpec.clampLeftStickMode(p.getInt("lstick_mode", TouchLayoutSpec.LSTICK_STANDARD));
        out.autoRunLock = p.getBoolean("auto_run", false);
        out.rightStickMode = TouchLayoutSpec.clampRightStickMode(p.getInt("rstick_mode", TouchLayoutSpec.RSTICK_STANDARD));
        out.cameraSens = TouchLayoutSpec.clampCameraSens(p.getFloat("cam_sens", TouchLayoutSpec.DEFAULT_CAMERA_SENS));

        Set<String> screens = new LinkedHashSet<>();
        Map<String, ?> all = p.getAll();
        if (all != null) {
            for (String k : all.keySet()) {
                int at = k.indexOf('@');
                if (at <= 0 || at + 1 >= k.length()) continue;
                String prefix = k.substring(0, at);
                String scr = k.substring(at + 1);
                if (prefix.startsWith("ctl") || "picture".equals(prefix)
                        || KEY_DEF_HIDDEN.equals(prefix) || KEY_DEF_EXTRAS.equals(prefix)) {
                    screens.add(scr);
                }
            }
        }
        for (String scr : screens) {
            TouchLayoutSpec.ScreenLayout s = loadDefaultScreen(p, scr);
            out.screens.put(scr, s);
        }
        return out;
    }

    /** Loads one screen's layout for Global Default directly (used when TouchControls discovers a new screen key). */
    static TouchLayoutSpec.ScreenLayout loadDefaultScreen(Context c, String screenKey) {
        return loadDefaultScreen(prefs(c), screenKey);
    }

    private static TouchLayoutSpec.ScreenLayout loadDefaultScreen(SharedPreferences p, String scr) {
        TouchLayoutSpec.ScreenLayout s = new TouchLayoutSpec.ScreenLayout();
        for (int g = 0; g < TouchLayoutSpec.BASE_COUNT; g++) {
            String raw = p.getString("ctl" + g + "@" + scr, null);
            if (raw == null) continue;
            String[] v = raw.split(" ");
            try {
                if (v.length >= 1) s.dx[g] = Float.parseFloat(v[0]);
                if (v.length >= 2) s.dy[g] = Float.parseFloat(v[1]);
                if (v.length >= 3) s.sc[g] = TouchLayoutSpec.clampCtlScale(Float.parseFloat(v[2]));
            } catch (RuntimeException ignored) {}
        }
        String pic = p.getString("picture@" + scr, null);
        if (pic != null) {
            String[] pv = pic.split(" ");
            try {
                if (pv.length >= 1) s.placeX = TouchLayoutSpec.clampUnit(Float.parseFloat(pv[0]), 0.5f);
                if (pv.length >= 2) s.placeY = TouchLayoutSpec.clampUnit(Float.parseFloat(pv[1]), 0.5f);
            } catch (RuntimeException ignored) {}
        }
        String hid = p.getString(KEY_DEF_HIDDEN + "@" + scr, "");
        if (hid != null && !hid.isEmpty()) {
            for (String tok : hid.split(",")) {
                try {
                    int idx = Integer.parseInt(tok.trim());
                    if (idx >= 0 && idx < TouchLayoutSpec.BASE_COUNT) s.hidden[idx] = true;
                } catch (NumberFormatException ignored) {}
            }
        }
        String ext = p.getString(KEY_DEF_EXTRAS + "@" + scr, "");
        if (ext != null && !ext.isEmpty()) {
            try {
                TouchLayoutSpec.Profile tmp = TouchLayoutSpec.fromJson("{\"screens\":{\"s\":" + ext + "}}", TouchLayoutSpec.ID_DEFAULT, "Default");
                TouchLayoutSpec.ScreenLayout parsed = tmp.screens.get("s");
                if (parsed != null) {
                    s.extras.clear();
                    s.extras.addAll(parsed.extras);
                }
            } catch (RuntimeException ignored) {}
        }
        if (s.visibleCount() == 0) s.hidden[9] = false;
        return s;
    }

    /** Saves profile back to its backing storage ("default", "game:<TID>", or "tpl:<slug>"). Built-in presets cannot be overwritten directly. */
    static void saveProfile(Context c, TouchLayoutSpec.Profile profile) {
        if (profile == null || profile.id == null) return;
        SharedPreferences p = prefs(c);
        SharedPreferences.Editor e = p.edit();
        if (TouchLayoutSpec.ID_DEFAULT.equals(profile.id)) {
            e.putFloat("opacity", TouchLayoutSpec.clampOpacity(profile.opacity));
            e.putFloat("scale", TouchLayoutSpec.clampScale(profile.scale));
            e.putBoolean("haptics", profile.haptics);
            e.putInt("lstick_mode", TouchLayoutSpec.clampLeftStickMode(profile.leftStickMode));
            e.putBoolean("auto_run", profile.autoRunLock);
            e.putInt("rstick_mode", TouchLayoutSpec.clampRightStickMode(profile.rightStickMode));
            e.putFloat("cam_sens", TouchLayoutSpec.clampCameraSens(profile.cameraSens));
            for (Map.Entry<String, TouchLayoutSpec.ScreenLayout> en : profile.screens.entrySet()) {
                String scr = en.getKey();
                if (TouchLayoutSpec.SCREEN_WILDCARD.equals(scr)) continue;
                TouchLayoutSpec.ScreenLayout s = en.getValue();
                for (int g = 0; g < TouchLayoutSpec.BASE_COUNT; g++) {
                    e.putString("ctl" + g + "@" + scr, s.dx[g] + " " + s.dy[g] + " " + s.sc[g]);
                }
                if (!Float.isNaN(s.placeY)) e.putString("picture@" + scr, s.placeX + " " + s.placeY);
                StringBuilder hb = new StringBuilder();
                for (int g = 0; g < TouchLayoutSpec.BASE_COUNT; g++) {
                    if (s.hidden[g]) { if (hb.length() > 0) hb.append(','); hb.append(g); }
                }
                if (hb.length() > 0) e.putString(KEY_DEF_HIDDEN + "@" + scr, hb.toString());
                else e.remove(KEY_DEF_HIDDEN + "@" + scr);

                if (s.extras.isEmpty()) {
                    e.remove(KEY_DEF_EXTRAS + "@" + scr);
                } else {
                    TouchLayoutSpec.Profile wrap = new TouchLayoutSpec.Profile(TouchLayoutSpec.ID_DEFAULT, "Default");
                    TouchLayoutSpec.ScreenLayout onlyExt = new TouchLayoutSpec.ScreenLayout();
                    onlyExt.extras.addAll(s.extras);
                    wrap.screens.put("s", onlyExt);
                    String j = TouchLayoutSpec.toJson(wrap);
                    int idx = j.indexOf("\"s\":");
                    if (idx >= 0) {
                        String scrObj = j.substring(idx + 4, j.length() - 2);
                        e.putString(KEY_DEF_EXTRAS + "@" + scr, scrObj);
                    }
                }
            }
            e.commit();
            return;
        }
        if (profile.id.startsWith(TouchLayoutSpec.PREFIX_GAME)) {
            String tid = profile.id.substring(TouchLayoutSpec.PREFIX_GAME.length());
            e.putString(Prefs.gameKey(KEY_GAME_DATA, tid), TouchLayoutSpec.toJson(profile));
            e.commit();
            return;
        }
        if (profile.id.startsWith(TouchLayoutSpec.PREFIX_TEMPLATE)) {
            String slug = profile.id.substring(TouchLayoutSpec.PREFIX_TEMPLATE.length());
            ensureTemplateSlug(p, e, slug);
            e.putString(KEY_TPL_DATA + slug, TouchLayoutSpec.toJson(profile));
            e.commit();
        }
    }

    /** Saves a forked snapshot as this game's own custom layout and switches assignment to "custom". */
    static TouchLayoutSpec.Profile forkGameToCustom(Context c, String titleId, TouchLayoutSpec.Profile snapshot) {
        String tid = TouchLayoutSpec.normTitle(titleId);
        TouchLayoutSpec.Profile custom = snapshot.copyWith(TouchLayoutSpec.gameProfileId(tid), "Custom");
        SharedPreferences.Editor e = prefs(c).edit();
        e.putString(Prefs.gameKey(KEY_GAME_DATA, tid), TouchLayoutSpec.toJson(custom));
        e.putString(Prefs.gameKey(KEY_GAME_ASSIGN, tid), "custom");
        e.commit();
        return custom;
    }

    /** Copies effective layout of sourceTitleId into targetTitleId as a custom layout. */
    static void copyGameLayout(Context c, String sourceTitleId, String targetTitleId) {
        TouchLayoutSpec.Profile src = loadForGame(c, sourceTitleId);
        forkGameToCustom(c, targetTitleId, src);
    }

    /** Clears custom layout data for titleId and reverts its assignment to Global Default. */
    static void clearGameCustom(Context c, String titleId) {
        String tid = TouchLayoutSpec.normTitle(titleId);
        if (tid.isEmpty()) return;
        SharedPreferences.Editor e = prefs(c).edit();
        e.remove(Prefs.gameKey(KEY_GAME_ASSIGN, tid));
        e.remove(Prefs.gameKey(KEY_GAME_DATA, tid));
        e.commit();
    }

    // ---- User templates ----
    static List<TouchLayoutSpec.Profile> listTemplates(Context c) {
        SharedPreferences p = prefs(c);
        List<TouchLayoutSpec.Profile> out = new ArrayList<>();
        for (String slug : templateSlugs(p)) {
            String json = p.getString(KEY_TPL_DATA + slug, null);
            if (json == null) continue;
            try {
                out.add(TouchLayoutSpec.fromJson(json, TouchLayoutSpec.templateProfileId(slug), slug));
            } catch (RuntimeException ignored) {}
        }
        return out;
    }

    static boolean hasTemplate(Context c, String tplId) {
        if (tplId == null || !tplId.startsWith(TouchLayoutSpec.PREFIX_TEMPLATE)) return false;
        String slug = tplId.substring(TouchLayoutSpec.PREFIX_TEMPLATE.length());
        return prefs(c).contains(KEY_TPL_DATA + slug);
    }

    static TouchLayoutSpec.Profile createTemplate(Context c, String name, TouchLayoutSpec.Profile source) {
        String cleanName = (name == null || name.trim().isEmpty()) ? "Template" : name.trim();
        SharedPreferences p = prefs(c);
        Set<String> used = new LinkedHashSet<>(templateSlugs(p));
        String base = cleanName.toLowerCase(Locale.ROOT).replaceAll("[^a-z0-9]+", "_");
        base = base.replaceAll("^_+|_+$", "");
        if (base.isEmpty()) base = "tpl";
        String slug = base;
        int n = 2;
        while (used.contains(slug) || p.contains(KEY_TPL_DATA + slug)) slug = base + "_" + (n++);
        String id = TouchLayoutSpec.templateProfileId(slug);
        TouchLayoutSpec.Profile created = (source != null ? source : loadDefault(c)).copyWith(id, cleanName);
        SharedPreferences.Editor e = p.edit();
        ensureTemplateSlug(p, e, slug);
        e.putString(KEY_TPL_DATA + slug, TouchLayoutSpec.toJson(created));
        e.commit();
        return created;
    }

    static void renameTemplate(Context c, String tplId, String newName) {
        if (!hasTemplate(c, tplId)) return;
        String clean = newName == null ? "" : newName.trim();
        if (clean.isEmpty()) return;
        TouchLayoutSpec.Profile p = loadById(c, tplId);
        p.name = clean;
        saveProfile(c, p);
    }

    static void deleteTemplate(Context c, String tplId) {
        if (tplId == null || !tplId.startsWith(TouchLayoutSpec.PREFIX_TEMPLATE)) return;
        String slug = tplId.substring(TouchLayoutSpec.PREFIX_TEMPLATE.length());
        SharedPreferences p = prefs(c);
        List<String> slugs = templateSlugs(p);
        slugs.remove(slug);
        SharedPreferences.Editor e = p.edit();
        e.putString(KEY_TPL_IDS, String.join("\n", slugs));
        e.remove(KEY_TPL_DATA + slug);
        Map<String, ?> all = p.getAll();
        if (all != null) {
            for (Map.Entry<String, ?> en : all.entrySet()) {
                if (en.getKey().startsWith(KEY_GAME_ASSIGN + "@") && tplId.equals(en.getValue())) {
                    e.remove(en.getKey());
                }
            }
        }
        e.commit();
    }

    /** Resets Global Default layout (for all screens) back to automatic Pro Controller defaults. */
    static void resetDefaultLayout(Context c) {
        SharedPreferences p = prefs(c);
        SharedPreferences.Editor e = p.edit();
        e.putFloat("opacity", TouchLayoutSpec.DEFAULT_OPACITY);
        e.putFloat("scale", TouchLayoutSpec.DEFAULT_SCALE);
        e.putBoolean("haptics", true);
        e.putInt("lstick_mode", TouchLayoutSpec.LSTICK_STANDARD);
        e.putBoolean("auto_run", false);
        e.putInt("rstick_mode", TouchLayoutSpec.RSTICK_STANDARD);
        e.putFloat("cam_sens", TouchLayoutSpec.DEFAULT_CAMERA_SENS);
        Map<String, ?> all = p.getAll();
        if (all != null) {
            for (String k : all.keySet()) {
                int at = k.indexOf('@');
                if (at <= 0) continue;
                String prefix = k.substring(0, at);
                if (prefix.startsWith("ctl") || "picture".equals(prefix)
                        || KEY_DEF_HIDDEN.equals(prefix) || KEY_DEF_EXTRAS.equals(prefix)) {
                    e.remove(k);
                }
            }
        }
        e.commit();
    }

    /** Short display label of the layout profile assigned to titleId. */
    static String label(Context c, String titleId) {
        if (titleId == null || titleId.isEmpty()) return "Default";
        String ref = assignmentRef(c, titleId);
        if (TouchLayoutSpec.ID_DEFAULT.equals(ref)) return "Default (Global)";
        if ("custom".equals(ref)) return "Custom (this game)";
        if (ref.startsWith(TouchLayoutSpec.PREFIX_PRESET)) {
            TouchLayoutSpec.Profile pr = TouchLayoutSpec.findPreset(ref);
            return pr != null ? "Preset: " + pr.name : "Default (Global)";
        }
        if (ref.startsWith(TouchLayoutSpec.PREFIX_TEMPLATE)) {
            TouchLayoutSpec.Profile tp = loadById(c, ref);
            return "Template: " + tp.name;
        }
        return "Default (Global)";
    }

    private static List<String> templateSlugs(SharedPreferences p) {
        String raw = p.getString(KEY_TPL_IDS, "");
        List<String> out = new ArrayList<>();
        if (raw == null || raw.isEmpty()) return out;
        for (String line : raw.split("\n")) {
            String t = line.trim();
            if (!t.isEmpty() && !out.contains(t)) out.add(t);
        }
        return out;
    }

    private static void ensureTemplateSlug(SharedPreferences p, SharedPreferences.Editor e, String slug) {
        List<String> slugs = templateSlugs(p);
        if (!slugs.contains(slug)) {
            slugs.add(slug);
            e.putString(KEY_TPL_IDS, String.join("\n", slugs));
        }
    }
}
