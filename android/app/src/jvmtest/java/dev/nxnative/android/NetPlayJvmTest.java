package dev.nxnative.android;

import java.util.Arrays;
import java.util.List;

/** The persisted LAN play choice to launch-environment boundary. Values are synthetic, never private peers. */
public final class NetPlayJvmTest {
    private static int checks;
    private static void equal(Object expected, Object actual) {
        checks++;
        if (!java.util.Objects.equals(expected, actual)) throw new AssertionError("expected " + expected + ", got " + actual);
    }
    private static void ok(boolean condition) {
        checks++;
        if (!condition) throw new AssertionError("condition failed");
    }
    public static void main(String[] args) {
        List<String> off = Arrays.asList("DM_NETWORK=off", "DM_LAN_PEERS=");
        equal(off, NetPlayConfig.env(false, "192.168.0.2"));
        equal(Arrays.asList("DM_NETWORK=lan", "DM_LAN_PEERS="), NetPlayConfig.env(true, ""));
        equal(Arrays.asList("DM_NETWORK=lan", "DM_LAN_PEERS="), NetPlayConfig.env(true, null));
        equal(Arrays.asList("DM_NETWORK=lan", "DM_LAN_PEERS=192.168.0.2"), NetPlayConfig.env(true, "192.168.0.2"));
        equal("192.168.0.2,10.0.0.3", NetPlayConfig.normalizePeers(" 192.168.000.002, 10.0.0.3 192.168.0.2 "));
        equal("127.0.0.1", NetPlayConfig.normalizePeers("127.0.0.1"));
        equal("", NetPlayConfig.normalizePeers("  "));
        for (String invalid : new String[] {"", "256.0.0.1", "192.168.0", "192.168.0.1.5", "host.example", "::1",
                "192.168.0.1:11452", "-1.0.0.1", "192.168.0.1\nDM_NETWORK=online", "0.0.0.0", "255.255.255.255", "224.0.0.1"})
            ok(NetPlayConfig.normalizePeers(invalid) == null || invalid.isEmpty());
        equal(off, NetPlayConfig.env(true, "256.0.0.1"));
        equal(off, NetPlayConfig.env(true, "192.168.0.1\nDM_NETWORK=online"));
        StringBuilder many = new StringBuilder();
        for (int i = 1; i <= 17; i++) { if (i > 1) many.append(','); many.append("10.0.0.").append(i); }
        ok(NetPlayConfig.normalizePeers(many.toString()) == null);   // 17 distinct peers exceed the transport's cap of 16
        System.out.println(checks + " LAN play configuration checks passed");
    }
}
