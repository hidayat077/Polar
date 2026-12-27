//! Big-core CPU thread placement matching `android/ondevice/dm_pack.c`.
//!
//! Without an explicit affinity mask, Android leaves background/foreground
//! `:pack` service work on the little cores. Selecting every core whose
//! `cpuinfo_max_freq` is at least 75% of the highest core frequency
//! (`freq * 4 >= top * 3`) pins work to the performance/prime cluster while
//! leaving the efficiency cores for the system.

use std::fs;
use std::path::Path;

const CPU_SYSFS_ROOT: &str = "/sys/devices/system/cpu";

/// Parse a `cpuinfo_max_freq` sysfs file (kHz) into a positive frequency value.
pub fn parse_cpu_max_khz(contents: &str) -> Option<u64> {
    let trimmed = contents.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val = trimmed.parse::<u64>().ok()?;
    if val == 0 {
        None
    } else {
        Some(val)
    }
}

/// Select all CPU indices whose maximum clock is at least 75% of the peak clock
/// (`freq * 4 >= top * 3`, matching `dm_pack.c`).
///
/// Returns `(top_khz, selected_cpu_indices)`. When no positive frequencies are
/// present, returns `(0, Vec::new())`.
pub fn select_fast_cores(freqs_khz: &[Option<u64>]) -> (u64, Vec<usize>) {
    let top = freqs_khz.iter().flatten().copied().max().unwrap_or(0);
    if top == 0 {
        return (0, Vec::new());
    }
    let threshold = u128::from(top) * 3;
    let selected = freqs_khz
        .iter()
        .enumerate()
        .filter_map(|(cpu, freq)| {
            let k = (*freq)?;
            if u128::from(k) * 4 >= threshold {
                Some(cpu)
            } else {
                None
            }
        })
        .collect();
    (top, selected)
}

/// Format the `[pack] thread placement` log line matching `dm_pack.c`.
pub fn format_placement_message(selected_count: usize, total_cpus: usize, top_khz: u64) -> String {
    let min_mhz = top_khz * 3 / 4000;
    format!(
        "[pack] thread placement: {selected_count} of {total_cpus} cores ({min_mhz} MHz or more): the little cores stay with the system"
    )
}

/// Read `cpuinfo_max_freq` for CPUs `0..cpu_count` under `sysfs_root`.
pub fn read_cpu_freqs_from(sysfs_root: &Path, cpu_count: usize) -> Vec<Option<u64>> {
    (0..cpu_count)
        .map(|cpu| {
            let path = sysfs_root
                .join(format!("cpu{cpu}"))
                .join("cpufreq")
                .join("cpuinfo_max_freq");
            let text = fs::read_to_string(path).ok()?;
            parse_cpu_max_khz(&text)
        })
        .collect()
}

/// Pin the current thread (and inherited worker threads) to fast cores
/// (`freq * 4 >= top * 3`).
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn pin_fast_cores() {
    // SAFETY: `sysconf(_SC_NPROCESSORS_CONF)` is thread-safe and takes no pointers.
    let raw_n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_CONF) };
    if raw_n <= 0 {
        return;
    }
    let max_set = libc::CPU_SETSIZE as usize;
    let total = usize::try_from(raw_n).unwrap_or(0).min(max_set);
    if total == 0 {
        return;
    }

    let freqs = read_cpu_freqs_from(Path::new(CPU_SYSFS_ROOT), total);
    let (top, fast) = select_fast_cores(&freqs);
    if top == 0 || fast.is_empty() {
        return;
    }

    // SAFETY: `cpu_set_t` is a plain bitset struct; every `cpu` index in `fast`
    // is `< total <= CPU_SETSIZE`, so `CPU_SET` stays strictly in bounds.
    let rc = unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_ZERO(&mut set);
        for &cpu in &fast {
            if cpu < max_set {
                libc::CPU_SET(cpu, &mut set);
            }
        }
        libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set)
    };

    if rc != 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        eprintln!("[pack] thread placement: sched_setaffinity failed, errno {errno}");
    } else {
        eprintln!("{}", format_placement_message(fast.len(), total, top));
    }
}

/// No-op fallback on non-Linux/non-Android hosts.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn pin_fast_cores() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cpu_max_khz_handles_valid_and_invalid_inputs() {
        assert_eq!(parse_cpu_max_khz("3187200\n"), Some(3_187_200));
        assert_eq!(parse_cpu_max_khz("  2419200 \r\n"), Some(2_419_200));
        assert_eq!(parse_cpu_max_khz("0\n"), None);
        assert_eq!(parse_cpu_max_khz(""), None);
        assert_eq!(parse_cpu_max_khz("not-a-number"), None);
        assert_eq!(parse_cpu_max_khz("-100"), None);
    }

    #[test]
    fn select_fast_cores_snapdragon_870_picks_four_big_cores() {
        // Snapdragon 870 (kona): 4x A55 @ 1.80 GHz, 3x A77 @ 2.42 GHz, 1x Prime @ 3.19 GHz.
        // 75% of 3,187,200 kHz = 2,390,400 kHz -> selects CPUs 4, 5, 6, 7.
        let sd870 = [
            Some(1_804_800),
            Some(1_804_800),
            Some(1_804_800),
            Some(1_804_800),
            Some(2_419_200),
            Some(2_419_200),
            Some(2_419_200),
            Some(3_187_200),
        ];

        let (top, fast) = select_fast_cores(&sd870);
        assert_eq!(top, 3_187_200);
        assert_eq!(fast, vec![4, 5, 6, 7]);
        assert_eq!(
            format_placement_message(fast.len(), sd870.len(), top),
            "[pack] thread placement: 4 of 8 cores (2390 MHz or more): the little cores stay with the system"
        );
    }

    #[test]
    fn select_fast_cores_exact_75_percent_boundary_and_missing_sysfs() {
        let exact = [Some(2_999_999), Some(3_000_000), Some(4_000_000), None];
        let (top, fast) = select_fast_cores(&exact);
        assert_eq!(top, 4_000_000);
        assert_eq!(fast, vec![1, 2]);

        let none = [None, None, Some(0)];
        assert_eq!(select_fast_cores(&none), (0, Vec::new()));
    }

    #[test]
    fn read_cpu_freqs_from_synthetic_sysfs_tree() {
        let base = std::env::temp_dir().join(format!(
            "polar_jni_cpufreq_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let freqs_in = [1_804_800u64, 2_419_200u64, 3_187_200u64];
        for (idx, freq) in freqs_in.iter().enumerate() {
            let dir = base.join(format!("cpu{idx}")).join("cpufreq");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("cpuinfo_max_freq"), format!("{freq}\n")).unwrap();
        }

        let read = read_cpu_freqs_from(&base, 4);
        assert_eq!(
            read,
            vec![Some(1_804_800), Some(2_419_200), Some(3_187_200), None]
        );
        let (_, fast) = select_fast_cores(&read);
        assert_eq!(fast, vec![1, 2]);

        let _ = fs::remove_dir_all(&base);
    }
}
