package dev.nxnative.android;

import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.text.InputType;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Toast;

import java.util.Collections;
import java.util.List;

/** Opt-in LAN play (DM_NETWORK=lan) for every game. Applied at the next start, before the game's typed environment lines (which win). */
final class NetPlay {
    private NetPlay() {}

    private static SharedPreferences p(Context c) { return Prefs.of(c); }
    private static String k(String key, String id) { return Prefs.gameKey(key, id); }
    private static String get(Context c, String key, String id) { return p(c).getString(k(key, id), ""); }

    private static boolean on(Context c, String id) { return "on".equals(get(c, "net_mode", id)); }

    /** No lines until the player makes a choice here, so a DM_NETWORK from env.txt or the typed lines still governs a game whose LAN play was never touched. */
    static List<String> env(Context c, String id) {
        if (!p(c).contains(k("net_mode", id))) return Collections.emptyList();
        return NetPlayConfig.env(on(c, id), get(c, "net_peers", id));
    }

    static String label(Context c, String id) {
        return on(c, id) ? Tx.s(R.string.game_lan_play_same_wifi) : Tx.s(R.string.game_off);
    }

    static void dialog(MainActivity a, Game g, Runnable done) {
        String id = g.titleId;
        new PadFocus.Builder(a).setTitle(Tx.s(R.string.game_lan_play))
                .setSingleChoiceItems(new String[] {Tx.s(R.string.game_off), Tx.s(R.string.game_lan_play)},
                        on(a, id) ? 1 : 0, (x, w) -> {
                    x.dismiss();
                    if (w == 0) {
                        if (p(a).edit().putString(k("net_mode", id), "off").commit()) done.run();
                        else Toast.makeText(a, Tx.s(R.string.game_could_not_save_lan_play), Toast.LENGTH_LONG).show();
                    } else peers(a, g, done);
                }).setNegativeButton(Tx.s(R.string.common_cancel), null).show();
    }

    /** The other players' addresses on this network; empty relies on broadcast, which some networks block (the saved list is kept while off). */
    private static void peers(MainActivity a, Game g, Runnable done) {
        String id = g.titleId;
        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(Ui.small(a, Tx.s(R.string.game_lan_play_intro)));
        EditText field = new EditText(a);
        field.setInputType(InputType.TYPE_CLASS_TEXT);
        field.setSingleLine(true);
        field.setHint(Tx.s(R.string.game_lan_peers_hint));
        field.setText(get(a, "net_peers", id));
        box.addView(field);
        AlertDialog d = Ui.sheet(a, Tx.s(R.string.game_lan_play), box).setPositiveButton(Tx.s(R.string.game_save), null).setNegativeButton(Tx.s(R.string.common_cancel), null).create();
        d.setOnShowListener(ig -> { d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String normalized = NetPlayConfig.normalizePeers(field.getText().toString());
            if (normalized == null) {
                field.setError(Tx.s(R.string.game_lan_peers_invalid));
                field.requestFocus();
                return;
            }
            boolean saved = p(a).edit().putString(k("net_mode", id), "on").putString(k("net_peers", id), normalized).commit();
            if (!saved) { Toast.makeText(a, Tx.s(R.string.game_could_not_save_lan_play), Toast.LENGTH_LONG).show(); return; }
            d.dismiss();
            done.run();
        }); });
        d.show();
    }
}
