package dev.nxnative.android;

/** DlcList (the DLC list's numbers) on the JVM, driven by dm/tools/tests/test_android_dlc.py. Prints "ok" or the failed checks. */
public final class DlcJvmTest {
    private static int fails;
    private static void check(boolean c, String m) { if (!c) { fails++; System.out.println("FAIL " + m); } }

    public static void main(String[] args) {
        long app = Long.parseUnsignedLong("010035F022078000", 16);
        check(DlcList.indexOf(app, Long.parseUnsignedLong("010035F022079001", 16)) == 1, "first add-on is index 1");
        check(DlcList.indexOf(app, Long.parseUnsignedLong("010035F022079007", 16)) == 7, "index 7");
        check(DlcList.indexOf(app, Long.parseUnsignedLong("010035F02207900E", 16)) == 14, "index 14");
        check(DlcList.indexOf(app, app + 0x1000) == -1, "index 0 is not used");
        check(DlcList.indexOf(app, app + 0x1000 + DlcList.MAX_INDEX + 1) == -1, "past the largest index");
        check(DlcList.indexOf(app, Long.parseUnsignedLong("0100AB401F137001", 16)) == -1, "another game's add-on");
        check(DlcList.indexOf(app, app) == -1, "the game itself is no add-on");
        for (int i : new int[] {1, 2, 7, 14, DlcList.MAX_INDEX}) check(DlcList.indexOf(app, DlcList.titleIdOf(app, i)) == i, "round trip " + i);
        check(DlcList.hex(app).equals("010035F022078000"), "hex is 16 upper-case digits: " + DlcList.hex(app));
        check(DlcList.hex(0xAB).equals("00000000000000AB"), "hex pads: " + DlcList.hex(0xAB));
        System.out.println(fails == 0 ? "ok" : fails + " failed");
        if (fails != 0) System.exit(1);
    }
}
