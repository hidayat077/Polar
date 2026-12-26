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
import android.widget.TextView;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.Set;

/**
 * Game settings' Cheats row for a game whose profile has cheat files (Prefs.cheatsGame): one compact row in Game options that opens a clean sheet with the
 * Cheats switch, the game's built-in file, any imported .txt files (with one-tap Remove), Add cheat file (.txt), and Export / Restore backup (.zip).
 * The files and checks live in Cheats.java. Only &lt;files&gt;/cheats/&lt;title ID&gt;/ is written.
 */
final class CheatsUi {
    private CheatsUi() {}

    static final int PICK_FILE = 60, PICK_ZIP = 61, CREATE_ZIP = 62;
    private static Game pendingFor;

    /** The game's cheats folder in the app's own storage: the merged file a start writes (DM_CHEATS) and imported/ with the player's files */
    static File folder(Context c, String titleId) { return new File(new File(c.getFilesDir(), "cheats"), titleId); }

    /** The game's main builds (first 16 hex digits): its pack's build rows, else its profile's builds (a game not prepared yet) */
    static Set<String> builds(Game g) {
        if (g.packDir != null) {
            try { Set<String> b = Cheats.builds16(String.join(" ", Pack.read(new File(g.packDir)).builds)); if (!b.isEmpty()) return b; } catch (IOException ignored) { }
        }
        Profile p = Profile.of(g.titleId);
        return Cheats.builds16(p == null ? "" : p.builds);
    }

    /** Short status label for Game settings' Cheats row */
    static String summary(Context c, Game g) {
        boolean on = Prefs.cheats(c, g.titleId);
        int n = Cheats.importedFiles(folder(c, g.titleId)).size();
        if (n == 0) return Tx.s(on ? R.string.game_on : R.string.game_off);
        return Tx.s(on ? R.string.cheats_on_added : R.string.cheats_off_added, n);
    }

    /** One clean row into Game settings' Game options */
    static void rows(MainActivity a, Game g, java.util.function.Consumer<Ui.Setting> add, Runnable again) {
        add.accept(new Ui.Setting(a, "🧪", a.getString(R.string.cheats_title), v -> sheet(a, g, again))
                .value(summary(a, g)).chevron(a));
    }

    /** The Cheats sheet: enable switch, file list with direct Remove, and Add / Backup actions */
    static void sheet(MainActivity a, Game g, Runnable again) {
        String id = g.titleId;
        File folder = folder(a, id);
        Set<String> builds = builds(g);
        String build = builds.isEmpty() ? null : builds.iterator().next();
        File shipped = g.packDir != null ? Cheats.packFile(new File(g.packDir), build) : null;
        List<File> imported = Cheats.importedFiles(folder);

        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        AlertDialog[] dialog = new AlertDialog[1];

        LinearLayout toggleCard = Ui.add(box, Ui.listCard(a), 4);
        Ui.Setting sw = new Ui.Setting(a, "🧪", a.getString(R.string.cheats_title), null)
                .toggle(a, Prefs.cheats(a, id), (b, on) -> { Prefs.cheats(a, id, on); again.run(); })
                .says(a.getString(R.string.cheats_on), a.getString(R.string.cheats_off));
        toggleCard.addView(sw.view);

        Ui.add(box, Ui.section(a, a.getString(R.string.cheats_files_title)), 14);
        if (shipped == null && imported.isEmpty()) {
            Ui.add(box, Ui.small(a, a.getString(R.string.cheats_empty)), 6);
        } else {
            LinearLayout filesCard = Ui.add(box, Ui.listCard(a), 6);
            if (shipped != null) {
                filesCard.addView(new Ui.Setting(a, "📄", shipped.getName(), null)
                        .value(a.getString(R.string.cheats_shipped)).view);
            }
            for (File f : imported) {
                LinearLayout row = Ui.row(a);
                row.setPadding(Ui.dp(a, 14), Ui.dp(a, 10), Ui.dp(a, 10), Ui.dp(a, 10));
                row.setMinimumHeight(Ui.dp(a, 52));
                TextView name = Ui.text(a, f.getName(), 14, R.color.bn_text, 600);
                name.setMaxLines(2);
                row.addView(name, Ui.weight());
                LinearLayout.LayoutParams blp = Ui.wrap();
                blp.setMarginStart(Ui.dp(a, 8));
                android.widget.Button rm = Ui.button(a, a.getString(R.string.cheats_remove), Ui.Kind.DANGER, v -> {
                    if (dialog[0] != null) dialog[0].dismiss();
                    Ui.confirmDanger(a, a.getString(R.string.cheats_remove) + " " + f.getName() + "?",
                            Tx.s(R.string.game_its_cheats_leave_the_in),
                            a.getString(R.string.cheats_remove),
                            () -> { Cheats.remove(folder, f.getName()); again.run(); sheet(a, g, again); });
                });
                rm.setMinimumHeight(Ui.dp(a, 38));
                rm.setMinHeight(Ui.dp(a, 38));
                rm.setTextSize(13);
                rm.setPadding(Ui.dp(a, 12), 0, Ui.dp(a, 12), 0);
                row.addView(rm, blp);
                filesCard.addView(row, Ui.fill());
            }
        }

        Ui.add(box, Ui.button(a, a.getString(R.string.cheats_import_file), Ui.Kind.PRIMARY, v -> {
            if (dialog[0] != null) dialog[0].dismiss();
            pendingFor = g;
            a.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), PICK_FILE);
        }), 14, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        LinearLayout backup = Ui.add(box, Ui.row(a), 8);
        backup.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams leftLp = Ui.weight();
        leftLp.setMarginEnd(Ui.dp(a, 4));
        backup.addView(Ui.button(a, a.getString(R.string.cheats_export), Ui.Kind.TONAL, v -> {
            if (dialog[0] != null) dialog[0].dismiss();
            pendingFor = g;
            a.startActivityForResult(new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/zip")
                    .putExtra(Intent.EXTRA_TITLE, Cheats.zipName(id, new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).format(new Date()))), CREATE_ZIP);
        }), leftLp);
        LinearLayout.LayoutParams rightLp = Ui.weight();
        rightLp.setMarginStart(Ui.dp(a, 4));
        backup.addView(Ui.button(a, a.getString(R.string.cheats_import_zip), Ui.Kind.TONAL, v -> {
            if (dialog[0] != null) dialog[0].dismiss();
            pendingFor = g;
            a.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), PICK_ZIP);
        }), rightLp);

        Ui.add(box, Ui.small(a, a.getString(R.string.cheats_save_note)), 10);

        dialog[0] = Ui.sheet(a, a.getString(R.string.cheats_title) + " · " + g.name, box)
                .setNegativeButton(Tx.s(R.string.common_close), null).show();
    }

    /** MainActivity.onActivityResult: the documents of Add cheat file, Export backup and Restore backup */
    static boolean documentResult(MainActivity a, int request, Uri doc) {
        if (request != PICK_FILE && request != PICK_ZIP && request != CREATE_ZIP) return false;
        Game g = pendingFor;
        pendingFor = null;
        if (g == null) return true;
        File folder = folder(a, g.titleId);
        Set<String> builds = builds(g);
        ContentResolver cr = a.getContentResolver();
        try {
            if (request == PICK_FILE) {
                File kept = Cheats.importFile(folder, read(cr, doc), name(cr, doc), builds);
                if (!Prefs.cheats(a, g.titleId)) Prefs.cheats(a, g.titleId, true);
                Toast.makeText(a, a.getString(R.string.cheats_imported, kept.getName()), Toast.LENGTH_LONG).show();
            } else if (request == PICK_ZIP) {
                Cheats.ZipContent c;
                try (InputStream in = cr.openInputStream(doc)) {
                    if (in == null) throw new IOException("the zip cannot be opened");
                    c = Cheats.readZip(in, g.titleId, builds);
                }
                int n = Cheats.takeZip(folder, c, builds);
                if (c.master != null) Prefs.cheats(a, g.titleId, c.master);
                if (c.on != null) Prefs.cheatsOn(a, g.titleId, c.on);
                Toast.makeText(a, a.getString(R.string.cheats_zip_done, n), Toast.LENGTH_LONG).show();
            } else {
                String build = builds.isEmpty() ? "" : builds.iterator().next();
                try (OutputStream os = cr.openOutputStream(doc)) {
                    if (os == null) throw new IOException("the place picked cannot be written");
                    Cheats.exportZip(os, g.titleId, build, folder, Prefs.cheats(a, g.titleId), Prefs.cheatsOn(a, g.titleId));
                }
                Toast.makeText(a, a.getString(R.string.cheats_exported), Toast.LENGTH_LONG).show();
            }
        } catch (IOException | RuntimeException e) {
            a.error(a.getString(R.string.cheats_refused, e.getMessage()));
        }
        a.gameSettingsTop();
        return true;
    }

    private static byte[] read(ContentResolver cr, Uri doc) throws IOException {
        try (InputStream in = cr.openInputStream(doc)) {
            if (in == null) throw new IOException("the file cannot be opened");
            ByteArrayOutputStream o = new ByteArrayOutputStream();
            byte[] b = new byte[8192];
            for (int n; (n = in.read(b)) > 0; ) { o.write(b, 0, n); if (o.size() > Cheats.MAX_FILE) break; }   // checkImport refuses it by its size
            return o.toByteArray();
        }
    }

    private static String name(ContentResolver cr, Uri doc) {
        try (Cursor c = cr.query(doc, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst() && !c.isNull(0)) return c.getString(0);
        } catch (RuntimeException ignored) { }
        String p = doc.getLastPathSegment();
        return p == null ? "" : p;
    }
}
