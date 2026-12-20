package dev.nxnative.android;

import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * Game settings' DLC row: lists add-ons found in the game's dump / companions (Pack.aocLinks) and any DLC .nsp / .nup files
 * imported into app storage (&lt;files&gt;/dlc/&lt;title ID&gt;/), lets the player turn each add-on on or off (Prefs.dlcOff),
 * remove imported files, and import new DLC files without touching the dump or saves.
 */
final class DlcUi {
    private DlcUi() {}

    static final int PICK_DLC = 64;
    private static Game pendingFor;
    private static Runnable pendingAfter;

    static File root(Context c, String titleId) { return new File(new File(c.getFilesDir(), "dlc"), titleId); }

    static int indexOfLink(String key) {
        if (key == null) return -1;
        int end = 0;
        while (end < key.length() && Character.isDigit(key.charAt(end))) end++;
        if (end == 0) return -1;
        try { return Integer.parseInt(key.substring(0, end)); } catch (NumberFormatException e) { return -1; }
    }

    /** Add-on links from imported .nsp / .nup files in &lt;files&gt;/dlc/&lt;title ID&gt;/ (index.nsp or index.nup -> path) */
    static Map<String, String> importedLinks(File root, String titleId) {
        Map<String, String> out = new LinkedHashMap<>();
        if (root == null || !root.isDirectory() || titleId == null) return out;
        long app;
        try { app = Long.parseUnsignedLong(titleId, 16); } catch (NumberFormatException e) { return out; }
        File[] files = root.listFiles();
        if (files == null) return out;
        Arrays.sort(files);
        for (File f : files) {
            if (!f.isFile() || !Nup.isNup(f)) continue;
            try {
                for (Nup.Pkg p : Nup.open(f).of(Nup.ADDON)) {
                    int idx = DlcList.indexOf(app, p.titleId);
                    if (idx < 0 || p.romfsDir == Nup.NONE) continue;
                    String key = idx + (f.getName().endsWith(Nup.EXT_NSP) ? Nup.EXT_NSP : Nup.EXT);
                    if (!out.containsKey(idx + Nup.EXT) && !out.containsKey(idx + Nup.EXT_NSP)) out.put(key, f.getAbsolutePath());
                }
            } catch (IOException | RuntimeException ignored) {
                // unreadable file in dlc dir
            }
        }
        return out;
    }

    /** Merges dump/pack links with imported DLC links, then filters out indices disabled in Prefs.dlcOff */
    static Map<String, String> activeLinks(Context c, String titleId, Map<String, String> baseLinks) {
        Map<String, String> all = new LinkedHashMap<>(baseLinks);
        for (Map.Entry<String, String> e : importedLinks(root(c, titleId), titleId).entrySet()) {
            int idx = indexOfLink(e.getKey());
            if (idx > 0 && !all.containsKey(String.valueOf(idx)) && !all.containsKey(idx + Nup.EXT) && !all.containsKey(idx + Nup.EXT_NSP)) {
                all.put(e.getKey(), e.getValue());
            }
        }
        Set<String> off = Prefs.dlcOff(c, titleId);
        if (!off.isEmpty()) {
            all.entrySet().removeIf(e -> {
                int idx = indexOfLink(e.getKey());
                return idx > 0 && off.contains(String.valueOf(idx));
            });
        }
        return all;
    }

    private static final class Entry {
        final int index;
        final String label;
        final File importedFile;
        Entry(int index, String label, File importedFile) { this.index = index; this.label = label; this.importedFile = importedFile; }
    }

    /** The game's title ID as a number, 0 when it is not hex (never: Game title IDs are) */
    private static long appId(Game g) {
        try { return Long.parseUnsignedLong(g.titleId, 16); } catch (NumberFormatException e) { return 0; }
    }

    /** An add-on's row: its index, its title ID (the game's + 0x1000 + the index) and the file it comes from */
    private static String label(long app, int idx, String file) {
        return Tx.s(R.string.game_dlc_entry, idx, app == 0 ? "?" : DlcList.hex(DlcList.titleIdOf(app, idx)), file);
    }

    private static List<Entry> listAll(Context c, Game g) {
        Map<Integer, Entry> byIdx = new LinkedHashMap<>();
        long app = appId(g);
        if (g.packDir != null && g.gameDir != null) {
            try {
                Map<String, String> base = Pack.read(new File(g.packDir)).aocLinks(new File(g.gameDir), null);
                for (Map.Entry<String, String> e : base.entrySet()) {
                    int idx = indexOfLink(e.getKey());
                    if (idx <= 0) continue;
                    byIdx.put(idx, new Entry(idx, label(app, idx, new File(e.getValue()).getName()), null));
                }
            } catch (IOException | RuntimeException ignored) { }
        }
        File impRoot = root(c, g.titleId);
        for (Map.Entry<String, String> e : importedLinks(impRoot, g.titleId).entrySet()) {
            int idx = indexOfLink(e.getKey());
            if (idx <= 0 || byIdx.containsKey(idx)) continue;
            File f = new File(e.getValue());
            byIdx.put(idx, new Entry(idx, label(app, idx, f.getName()), f));
        }
        List<Entry> out = new ArrayList<>(byIdx.values());
        out.sort((x, y) -> Integer.compare(x.index, y.index));
        return out;
    }

    /** The row, into Game settings' Game options */
    static void row(MainActivity a, Game g, java.util.function.Consumer<Ui.Setting> add, Runnable again) {
        List<Entry> all = listAll(a, g);
        Set<String> off = Prefs.dlcOff(a, g.titleId);
        int on = 0;
        for (Entry e : all) if (!off.contains(String.valueOf(e.index))) on++;
        add.accept(new Ui.Setting(a, "📦", Tx.s(R.string.game_dlc), v -> sheet(a, g, again))
                .value(all.isEmpty() ? Tx.s(R.string.game_dlc_none) : Tx.s(R.string.game_dlc_on_of, on, all.size()))
                .note(Tx.s(R.string.game_dlc_note)).chevron(a));
    }

    static void sheet(MainActivity a, Game g, Runnable again) {
        List<Entry> all = listAll(a, g);
        Set<String> off = Prefs.dlcOff(a, g.titleId);
        List<String> items = new ArrayList<>();
        for (Entry e : all) {
            boolean isOff = off.contains(String.valueOf(e.index));
            items.add(e.label + "  ·  " + Tx.s(isOff ? R.string.game_off : R.string.game_mods_on));
        }
        items.add(Tx.s(R.string.game_dlc_import));
        new PadFocus.Builder(a).setTitle(Tx.s(R.string.game_title_for, Tx.s(R.string.game_dlc), g.name))
                .setItems(items.toArray(new String[0]), (d, w) -> {
                    if (w == all.size()) { pick(a, g, again); return; }
                    entryMenu(a, g, all, all.get(w), again);
                })
                .setNegativeButton(Tx.s(R.string.common_close), null).show();
    }

    private static void entryMenu(MainActivity a, Game g, List<Entry> all, Entry e, Runnable again) {
        boolean isOff = Prefs.dlcOff(a, g.titleId).contains(String.valueOf(e.index));
        List<String> actions = new ArrayList<>();
        actions.add(Tx.s(isOff ? R.string.game_dlc_turn_on : R.string.game_dlc_turn_off));
        if (e.importedFile != null) actions.add(Tx.s(R.string.game_dlc_remove));
        new PadFocus.Builder(a).setTitle(e.label)
                .setItems(actions.toArray(new String[0]), (d, w) -> {
                    if (w == 0) {
                        Prefs.dlcSetOff(a, g.titleId, String.valueOf(e.index), !isOff);
                        again.run();
                        sheet(a, g, again);
                    } else if (w == 1 && e.importedFile != null) {
                        // One imported file may hold many add-ons (a DLC pack): removing it turns them all off, so say which and confirm first
                        List<Entry> same = new ArrayList<>();
                        for (Entry x : all) if (x.importedFile != null && x.importedFile.equals(e.importedFile)) same.add(x);
                        if (same.size() > 1) {
                            StringBuilder idx = new StringBuilder();
                            for (Entry x : same) { if (idx.length() > 0) idx.append(", "); idx.append('#').append(x.index); }
                            Ui.confirmDanger(a, e.importedFile.getName(), Tx.s(R.string.game_dlc_remove_many, same.size(), idx.toString()),
                                    Tx.s(R.string.game_dlc_remove), () -> removeFile(a, g, e, same, again));
                        } else removeFile(a, g, e, same, again);
                    }
                })
                .setNegativeButton(Tx.s(R.string.common_cancel), null).show();
    }

    /** Removes an imported DLC file and forgets the off state of every add-on it held (the next import of them starts on) */
    private static void removeFile(MainActivity a, Game g, Entry e, List<Entry> same, Runnable again) {
        if (!e.importedFile.delete()) {
            Toast.makeText(a, Tx.s(R.string.game_dlc_remove_failed, e.importedFile.getName()), Toast.LENGTH_LONG).show();
            return;
        }
        for (Entry x : same) Prefs.dlcSetOff(a, g.titleId, String.valueOf(x.index), false);
        again.run();
        sheet(a, g, again);
    }

    private static void pick(MainActivity a, Game g, Runnable again) {
        pendingFor = g;
        pendingAfter = again;
        Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*");
        a.startActivityForResult(i, PICK_DLC);
    }

    static boolean documentResult(MainActivity a, int request, Uri uri) {
        if (request != PICK_DLC) return false;
        Game g = pendingFor;
        Runnable after = pendingAfter;
        pendingFor = null;
        pendingAfter = null;
        if (g == null || uri == null) return true;
        String name = displayName(a.getContentResolver(), uri);
        String lower = name == null ? "" : name.toLowerCase(Locale.ROOT);
        if (!lower.endsWith(Nup.EXT_NSP) && !lower.endsWith(Nup.EXT)) {
            Toast.makeText(a, Tx.s(R.string.game_dlc_not_for_game), Toast.LENGTH_LONG).show();
            return true;
        }
        String ext = lower.endsWith(Nup.EXT_NSP) ? Nup.EXT_NSP : Nup.EXT;
        String safe = Mods.safeName(name);
        if (!safe.toLowerCase(Locale.ROOT).endsWith(ext)) safe = safe + ext;
        File dir = root(a, g.titleId);
        if (!dir.isDirectory() && !dir.mkdirs()) {
            Toast.makeText(a, "Cannot create DLC folder", Toast.LENGTH_LONG).show();
            return true;
        }
        File tmp = new File(dir, ".import-" + System.currentTimeMillis() + ext);
        try (InputStream in = a.getContentResolver().openInputStream(uri);
             FileOutputStream out = new FileOutputStream(tmp)) {
            if (in == null) throw new IOException("cannot open file");
            byte[] buf = new byte[65536];
            int n;
            while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
        } catch (IOException e) {
            tmp.delete();
            Toast.makeText(a, "DLC import failed: " + e.getMessage(), Toast.LENGTH_LONG).show();
            return true;
        }
        long app = 0;
        List<Integer> matched = new ArrayList<>();
        List<Long> found = new ArrayList<>();
        Nsp.Refused refused = null;
        try {
            app = Long.parseUnsignedLong(g.titleId, 16);
            for (Nup.Pkg p : Nup.open(tmp).of(Nup.ADDON)) {
                found.add(p.titleId);
                int idx = DlcList.indexOf(app, p.titleId);
                if (idx >= 0 && p.romfsDir != Nup.NONE && !matched.contains(idx)) matched.add(idx);
            }
        } catch (Nsp.Refused e) {   // an NSP this app does not read (e.g. an encrypted retail one): show why, as Add game does
            refused = e;
        } catch (IOException | RuntimeException e) {
            matched.clear();
        }
        if (refused != null) {
            tmp.delete();
            Ui.explain(a, Tx.s(R.string.home_cannot_use_this_nsp), refused.plain, refused.getMessage())
                    .setPositiveButton(android.R.string.ok, null).show();
            return true;
        }
        if (matched.isEmpty()) {
            tmp.delete();
            StringBuilder have = new StringBuilder();
            for (long t : found) { if (have.length() > 0) have.append(", "); have.append(DlcList.hex(t)); }
            Ui.explain(a, Tx.s(R.string.game_dlc_not_for_game),
                    Tx.s(R.string.game_dlc_expected, g.titleId, app == 0 ? g.titleId : DlcList.hex(app + 0x1000)),
                    Tx.s(R.string.game_dlc_found, have.length() == 0 ? "?" : have))
                    .setPositiveButton(android.R.string.ok, null).show();
            return true;
        }
        File dest = new File(dir, safe);
        if (dest.exists()) dest.delete();
        if (!tmp.renameTo(dest)) {
            tmp.delete();
            Toast.makeText(a, "Cannot save DLC file", Toast.LENGTH_LONG).show();
            return true;
        }
        java.util.Collections.sort(matched);
        StringBuilder idx = new StringBuilder();
        for (int i : matched) { if (idx.length() > 0) idx.append(", "); idx.append(Tx.s(R.string.game_dlc_index, i)); }
        Toast.makeText(a, Tx.s(R.string.game_dlc_added, safe, idx.toString()), Toast.LENGTH_LONG).show();
        if (after != null) after.run();
        sheet(a, g, after != null ? after : () -> {});
        return true;
    }

    private static String displayName(ContentResolver cr, Uri u) {
        try (Cursor c = cr.query(u, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) return c.getString(0);
        } catch (RuntimeException ignored) { }
        String p = u.getLastPathSegment();
        return p == null ? "dlc.nsp" : new File(p).getName();
    }
}
