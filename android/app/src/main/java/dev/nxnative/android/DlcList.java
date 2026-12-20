package dev.nxnative.android;

import java.util.Locale;

/**
 * The DLC list's numbers, with no Android types (DlcUi draws them): an add-on's index from its title ID and back.
 * An add-on's title ID is the game's + 0x1000 + the index, the range Nup.java and the host's aoc_load accept (1 to 2000).
 */
final class DlcList {
    private DlcList() {}

    /** The largest index aoc_load (dm/host/hle_misc.c), Nup.java and Pack.aocLinks accept */
    static final int MAX_INDEX = 2000;

    /** The add-on index of a DLC title ID, or -1 when it is not this game's add-on (index 0 is not used: the lists start at 1) */
    static int indexOf(long appTitleId, long dlcTitleId) {
        long idx = dlcTitleId - appTitleId - 0x1000;
        return idx > 0 && idx <= MAX_INDEX ? (int) idx : -1;
    }

    /** The title ID of an add-on index (the inverse of indexOf) */
    static long titleIdOf(long appTitleId, int index) { return appTitleId + 0x1000 + index; }

    /** 16 upper-case hex digits, as title IDs are written everywhere */
    static String hex(long titleId) { return String.format(Locale.ROOT, "%016X", titleId); }
}
