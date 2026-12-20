package dev.nxnative.android;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/** LAN play settings accepted by the network transport: a manual IPv4 peer list for DM_NETWORK=lan. No network I/O. */
final class NetPlayConfig {
    private NetPlayConfig() {}

    private static int decimal(String s, int max) {
        if (s.isEmpty()) return -1;
        int n = 0;
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c < '0' || c > '9') return -1;
            n = n * 10 + c - '0';
            if (n > max) return -1;
        }
        return n;
    }

    /** One IPv4 address in canonical form, or null. Unspecified, broadcast and multicast addresses are not peers. */
    private static String parseIpv4(String token) {
        String[] parts = token.split("\\.", -1);
        if (parts.length != 4) return null;
        StringBuilder canonical = new StringBuilder();
        long ip = 0;
        for (int i = 0; i < parts.length; i++) {
            if (parts[i].length() > 3) return null;
            int octet = decimal(parts[i], 255);
            if (octet < 0) return null;
            ip = (ip << 8) | octet;
            if (i != 0) canonical.append('.');
            canonical.append(octet);
        }
        if (ip == 0 || ip == 0xffffffffL || (ip >>> 28) == 14) return null;
        return canonical.toString();
    }

    /**
     * The peer list as the host reads it: addresses separated by commas, semicolons or whitespace, deduplicated,
     * at most 16 (the transport's peer cap). Empty input is the empty list; any malformed address makes the whole
     * list invalid (null), so a typo cannot silently drop a player.
     */
    static String normalizePeers(String value) {
        if (value == null || value.trim().isEmpty()) return "";
        List<String> out = new ArrayList<>();
        for (String token : value.trim().split("[,;\\s]+")) {
            String ip = parseIpv4(token);
            if (ip == null) return null;
            if (!out.contains(ip)) out.add(ip);
            if (out.size() > 16) return null;
        }
        return String.join(",", out);
    }

    static boolean validPeers(String value) {
        return normalizePeers(value) != null;
    }

    /** Off or invalid choices clear earlier global settings. The game's later typed environment lines can still override this choice. */
    static List<String> env(boolean enabled, String peers) {
        String normalized = enabled ? normalizePeers(peers) : null;
        if (normalized == null)
            return Arrays.asList("DM_NETWORK=off", "DM_LAN_PEERS=");
        return Arrays.asList("DM_NETWORK=lan", "DM_LAN_PEERS=" + normalized);
    }
}
