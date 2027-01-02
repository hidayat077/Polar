package dev.nxnative.android;

import java.util.Locale;

/**
 * PackService's automatic pause (ONDEVICE.md "The service and the screen"), with no Android classes so PackPolicyJvmTest runs it:
 * <ul>
 * <li>battery below 20 % and not charging: the job waits (the card says battery, never heat);</li>
 * <li>heat never pauses it: thermal status SEVERE (3) steps the workers down to at most {@link #SEVERE_WORKERS} ({@link #workers}), and CRITICAL (4) or worse down to one;
 *     never none. At critical status Android itself may close the app; the next start goes on from the step's kept results.</li>
 * </ul>
 * Jobs an older app paused for heat ("thermal") go on by themselves: {@link #reason} no longer returns it.
 */
final class PackPolicy {
    private PackPolicy() {}

    /** PowerManager.THERMAL_STATUS_* (API 29) */
    static final int NONE = 0, LIGHT = 1, MODERATE = 2, SEVERE = 3, CRITICAL = 4, EMERGENCY = 5, SHUTDOWN = 6;
    static final int BATTERY_MIN = 20;
    static final int SEVERE_WORKERS = 3;

    /** Why the job waits ("battery"), null when it may run. The other arguments are kept for the callers and the tests: heat is not a reason */
    static String reason(int batteryPct, boolean charging, int thermal, String was, boolean heatOverride) {
        return batteryPct < BATTERY_MIN && !charging ? "battery" : null;
    }

    /** Whether Go on anyway applies: never, there is no heat pause to lift */
    static boolean canOverride(String reason, int thermal) { return false; }

    /** The workers a step uses: what it would (wanted), at most {@link #SEVERE_WORKERS} at SEVERE heat, one from CRITICAL, never fewer than one */
    static int workers(int wanted, int thermal) {
        int base = Math.max(1, wanted);
        if (thermal >= CRITICAL) return 1;
        if (thermal >= SEVERE) return Math.min(base, SEVERE_WORKERS);
        return base;
    }

    /**
     * Safe shader worker count for available memory: pure-Rust shaders share one process (~214 MiB RSS on OT0),
     * so 2 GiB free RAM safely allows up to 4 workers while keeping lower tiers cautious on constrained devices.
     * Unknown memory (availBytes &lt;= 0) keeps wanted.
     */
    static int memoryWorkers(int wanted, long availBytes, boolean lowMemory) {
        int base = Math.max(1, wanted);
        if (lowMemory) return 1;
        if (availBytes <= 0) return base;
        long availMb = availBytes / (1024L * 1024L);
        int cap;
        if (availMb < 1024) cap = 1;
        else if (availMb < 2048) cap = 2;
        else cap = base;
        return Math.max(1, Math.min(base, cap));
    }

    static String thermalName(int s) {
        switch (s) {
            case NONE: return "none";
            case LIGHT: return "light";
            case MODERATE: return "moderate";
            case SEVERE: return "severe";
            case CRITICAL: return "critical";
            case EMERGENCY: return "emergency";
            case SHUTDOWN: return "shutdown";
            default: return "unknown";
        }
    }

    /** The readings behind a decision, for the step's log and the card: "thermal status 3 (severe), headroom 0.62, battery 80 %, charging" */
    static String readings(int batteryPct, boolean charging, int thermal, float headroom) {
        return "thermal status " + thermal + " (" + thermalName(thermal) + "), headroom " + (Float.isNaN(headroom) ? "not known" : String.format(Locale.ROOT, "%.2f", headroom))
                + ", battery " + batteryPct + " %" + (charging ? ", charging" : "");
    }
}
