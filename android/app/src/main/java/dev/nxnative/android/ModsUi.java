package dev.nxnative.android;

import android.app.AlertDialog;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;
import android.view.Gravity;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.util.List;
import java.util.Set;

/**
 * Game settings' Mods row: one compact row that opens a clean sheet listing the game's mods (each with a direct On/Off switch and Remove button) plus Add mod (.zip).
 * The folders and checks are Mods.java's. Only &lt;files&gt;/mods/&lt;title ID&gt;/ is written, never a dump or a save.
 */
final class ModsUi {
    private ModsUi() {}

    static final int PICK_MOD = 63;
    private static Game pendingFor;

    static File root(Context c, String titleId) { return Mods.root(c.getFilesDir(), titleId); }

    /** One clean row into Game settings' Game options */
    static void row(MainActivity a, Game g, java.util.function.Consumer<Ui.Setting> add, Runnable again) {
        File root = root(a, g.titleId);
        int on = Mods.on(root, Prefs.modsOff(a, g.titleId)), all = Mods.list(root).size();
        add.accept(new Ui.Setting(a, "🧩", Tx.s(R.string.game_mods), v -> sheet(a, g, again))
                .value(all == 0 ? Tx.s(R.string.game_mods_none) : Tx.s(R.string.game_mods_on_of, on, all))
                .chevron(a));
    }

    /** The Mods sheet: each mod with a direct On/Off switch and Remove button, plus Add mod (.zip) */
    static void sheet(MainActivity a, Game g, Runnable again) {
        File root = root(a, g.titleId);
        Set<String> off = Prefs.modsOff(a, g.titleId);
        List<File> mods = Mods.list(root);

        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        AlertDialog[] dialog = new AlertDialog[1];

        if (mods.isEmpty()) {
            Ui.add(box, Ui.small(a, Tx.s(R.string.game_mods_empty)), 4);
        } else {
            LinearLayout list = Ui.add(box, Ui.listCard(a), 4);
            for (File f : mods) {
                boolean isOn = !off.contains(f.getName());
                LinearLayout row = Ui.row(a);
                row.setPadding(Ui.dp(a, 14), Ui.dp(a, 10), Ui.dp(a, 10), Ui.dp(a, 10));
                row.setMinimumHeight(Ui.dp(a, 56));
                row.setGravity(Gravity.CENTER_VERTICAL);

                LinearLayout textCol = new LinearLayout(a);
                textCol.setOrientation(LinearLayout.VERTICAL);
                TextView name = Ui.text(a, f.getName(), 15, R.color.bn_text, 600);
                name.setMaxLines(2);
                textCol.addView(name);
                textCol.addView(Ui.small(a, Tx.s(R.string.game_mods_files, Mods.countFiles(f))));
                row.addView(textCol, Ui.weight());

                android.widget.Button rm = Ui.button(a, Tx.s(R.string.game_mods_remove), Ui.Kind.DANGER, v -> {
                    if (dialog[0] != null) dialog[0].dismiss();
                    Ui.confirmDanger(a, Tx.s(R.string.game_mods_remove_q, f.getName()),
                            Tx.s(R.string.game_mods_remove_note),
                            Tx.s(R.string.game_mods_remove),
                            () -> { Mods.remove(root, f.getName()); Prefs.modOff(a, g.titleId, f.getName(), false); again.run(); sheet(a, g, again); });
                });
                rm.setMinimumHeight(Ui.dp(a, 36));
                rm.setMinHeight(Ui.dp(a, 36));
                rm.setTextSize(12);
                rm.setPadding(Ui.dp(a, 10), 0, Ui.dp(a, 10), 0);
                LinearLayout.LayoutParams rlp = Ui.wrap();
                rlp.setMarginStart(Ui.dp(a, 8));
                row.addView(rm, rlp);

                Switch sw = new Switch(a);
                sw.setChecked(isOn);
                sw.setContentDescription(f.getName());
                sw.setOnCheckedChangeListener((b, on) -> {
                    Prefs.modOff(a, g.titleId, f.getName(), !on);
                    again.run();
                });
                LinearLayout.LayoutParams slp = Ui.wrap();
                slp.setMarginStart(Ui.dp(a, 6));
                row.addView(sw, slp);

                list.addView(row, Ui.fill());
            }
        }

        Ui.add(box, Ui.button(a, Tx.s(R.string.game_mods_import), Ui.Kind.PRIMARY, v -> {
            if (dialog[0] != null) dialog[0].dismiss();
            pendingFor = g;
            a.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), PICK_MOD);
        }), 14, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        Ui.add(box, Ui.small(a, Tx.s(R.string.game_mods_note)), 10);

        dialog[0] = Ui.sheet(a, Tx.s(R.string.game_mods_title, g.name), box)
                .setNegativeButton(Tx.s(R.string.common_close), null).show();
    }

    /** MainActivity.onActivityResult: the zip of Add mod (.zip) */
    static boolean documentResult(MainActivity a, int request, Uri doc) {
        if (request != PICK_MOD) return false;
        Game g = pendingFor;
        pendingFor = null;
        if (g == null || doc == null) return true;
        ContentResolver cr = a.getContentResolver();
        try (InputStream in = cr.openInputStream(doc)) {
            if (in == null) throw new IOException("the file cannot be opened");
            Mods.Imported r = Mods.importZip(in, root(a, g.titleId), name(cr, doc));
            Toast.makeText(a, Tx.s(R.string.game_mods_imported, r.dir.getName(), r.files), Toast.LENGTH_LONG).show();
        } catch (IOException | RuntimeException e) {
            a.error(Tx.s(R.string.game_mods_refused, String.valueOf(e.getMessage())));
        }
        a.gameSettingsTop();
        return true;
    }

    private static String name(ContentResolver cr, Uri doc) {
        try (Cursor c = cr.query(doc, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst() && !c.isNull(0)) return c.getString(0);
        } catch (RuntimeException ignored) { }
        String p = doc.getLastPathSegment();
        return p == null ? "mod" : p;
    }

    /** The overlay folders for a start: the mods that are on, "" when the game has none */
    static String overlay(Context c, String titleId) {
        return Mods.overlay(root(c, titleId), Prefs.modsOff(c, titleId));
    }
}
