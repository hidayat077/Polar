//! Sampled keep & known-transition library verification
//! (port of `dm/gfx/tools/shader_sample.py`).
//!
//! Exit codes:
//! - `0`  (`EXIT_ACCEPTED`): older library verified identical (or known transition) and adopted
//! - `10` (`EXIT_DIFFERENT`): at least one sampled shader differed
//! - `11` (`EXIT_INELIGIBLE`): ineligible header/ABI/inputs, disabled (`n=0`), or too few shaders checked
//! - `12` (`EXIT_STOPPED`): stopped/interrupted before a verdict (progress & resume state kept)
//! - `2`: invalid CLI argument

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use polar_core::game::{self, Game};
use polar_core::{
    CancelToken, EnvOverlay, LogSink, PolarError, Result, EXIT_INTERRUPTED, EXIT_SAMPLE_DIFF,
    EXIT_SAMPLE_STOPPED,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::abi::VkAbi;
use crate::borrowed::hex_lower;
use crate::chain;
use crate::delta::{restamped_header, VkLibrary};
use crate::layer;
use crate::seed;

pub const DEFAULT_N: usize = 300;
pub const DEFAULT_FIRST: usize = 200;
pub const SEED_ENV: &str = "DM_SHADER_SAMPLE_SEED";
pub const N_ENV: &str = "DM_SHADER_SAMPLE";
pub const FIRST_ENV: &str = "DM_SHADER_SAMPLE_FIRST";
pub const FIRST_LIST: &str = "shader_first.tsv";
pub const KEEP_FILE: &str = "sampled-keep.json";
pub const BATCH: usize = 16;
pub const MAX_MATES: usize = 200;
pub const MIN_SHARE: f64 = 0.5;

pub const EXIT_ACCEPTED: i32 = 0;
pub const EXIT_DIFFERENT: i32 = EXIT_SAMPLE_DIFF;
pub const EXIT_INELIGIBLE: i32 = 11;
pub const EXIT_STOPPED: i32 = EXIT_SAMPLE_STOPPED;
pub const INTERRUPTED: i32 = EXIT_INTERRUPTED;

pub const PROGRESS_FILE: &str = "progress.json";
pub const RESUME_FILE: &str = "resume.json";
pub const STOPPED_FILE: &str = "stopped.json";
pub const RESUME_FORMAT: u64 = 1;
pub const VERTEX: u8 = 0;
pub const CHAIN_AT: usize = 8;
pub const CHAIN_LEN: usize = 16;

pub const VERIFIED: &str = "verified.tsv";
pub const VERIFY_JSON: &str = "verify.json";
pub const KNOWN_DIR: &str = ".known-";
pub const KNOWN_JOURNAL: &str = "known-move.txt";

/// Exact CPython 3 `random.Random(int_seed)` MT19937 PRNG so `pick_sample` and
/// `draw_capped` produce 100% identical samples to `shader_sample.py`.
pub struct PyRandom {
    mt: [u32; 624],
    index: usize,
}

impl PyRandom {
    pub fn seed_i64(seed: i64) -> Self {
        let mag = seed.unsigned_abs();
        let mut key = Vec::new();
        if mag == 0 {
            key.push(0u32);
        } else {
            let mut v = mag;
            while v > 0 {
                key.push((v & 0xffff_ffff) as u32);
                v >>= 32;
            }
        }
        Self::init_by_array(&key)
    }

    fn init_genrand(s: u32) -> [u32; 624] {
        let mut mt = [0u32; 624];
        mt[0] = s;
        for mti in 1..624usize {
            let prev = mt[mti - 1];
            mt[mti] = 1_812_433_253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(mti as u32);
        }
        mt
    }

    fn init_by_array(init_key: &[u32]) -> Self {
        let mut mt = Self::init_genrand(19_650_218);
        let key_length = init_key.len();
        let mut i: usize = 1;
        let mut j: usize = 0;
        let mut k = 624usize.max(key_length);
        while k > 0 {
            let prev = mt[i - 1];
            mt[i] = (mt[i] ^ ((prev ^ (prev >> 30)).wrapping_mul(1_664_525)))
                .wrapping_add(init_key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                mt[0] = mt[623];
                i = 1;
            }
            if j >= key_length {
                j = 0;
            }
            k -= 1;
        }
        for _ in 0..623 {
            let prev = mt[i - 1];
            mt[i] = (mt[i] ^ ((prev ^ (prev >> 30)).wrapping_mul(1_566_083_941)))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                mt[0] = mt[623];
                i = 1;
            }
        }
        mt[0] = 0x8000_0000;
        Self { mt, index: 624 }
    }

    fn genrand_uint32(&mut self) -> u32 {
        const N: usize = 624;
        const M: usize = 397;
        const MATRIX_A: u32 = 0x9908_b0df;
        const UPPER_MASK: u32 = 0x8000_0000;
        const LOWER_MASK: u32 = 0x7fff_ffff;

        if self.index >= N {
            for kk in 0..(N - M) {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] = self.mt[kk + M] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            }
            for kk in (N - M)..(N - 1) {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] =
                    self.mt[kk + M - N] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            }
            let y = (self.mt[N - 1] & UPPER_MASK) | (self.mt[0] & LOWER_MASK);
            self.mt[N - 1] = self.mt[M - 1] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            self.index = 0;
        }

        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }

    pub fn getrandbits(&mut self, k: u32) -> u64 {
        if k == 0 {
            return 0;
        }
        if k <= 32 {
            return u64::from(self.genrand_uint32() >> (32 - k));
        }
        let words = k.div_ceil(32);
        let mut acc = 0u64;
        for i in 0..words {
            let mut r = self.genrand_uint32();
            let remaining = k - i * 32;
            if remaining < 32 {
                r >>= 32 - remaining;
            }
            acc |= u64::from(r) << (i * 32);
        }
        acc
    }

    pub fn randbelow(&mut self, n: usize) -> usize {
        if n <= 1 {
            return 0;
        }
        let k = (usize::BITS - n.leading_zeros()).max(1);
        loop {
            let r = self.getrandbits(k) as usize;
            if r < n {
                return r;
            }
        }
    }

    pub fn shuffle<T>(&mut self, x: &mut [T]) {
        for i in (1..x.len()).rev() {
            let j = self.randbelow(i + 1);
            x.swap(i, j);
        }
    }

    pub fn sample<T: Clone>(&mut self, population: &[T], k: usize) -> Vec<T> {
        let n = population.len();
        if k == 0 || n == 0 {
            return Vec::new();
        }
        let k = k.min(n);
        let mut setsize: usize = 21;
        if k > 5 {
            let exp = ((k * 3) as f64).log(4.0).ceil() as u32;
            setsize = setsize.saturating_add(4usize.saturating_pow(exp));
        }
        let mut result = Vec::with_capacity(k);
        if n <= setsize {
            let mut pool = population.to_vec();
            for i in 0..k {
                let j = self.randbelow(n - i);
                result.push(pool[j].clone());
                pool[j] = pool[n - i - 1].clone();
            }
        } else {
            let mut selected = HashSet::with_capacity(k);
            for _ in 0..k {
                let mut j = self.randbelow(n);
                while !selected.insert(j) {
                    j = self.randbelow(n);
                }
                result.push(population[j].clone());
            }
        }
        result
    }
}

/// Sample size from `DM_SHADER_SAMPLE` (default 300).
pub fn sample_size(env: &EnvOverlay) -> usize {
    let raw = env.get(N_ENV).map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return DEFAULT_N;
    }
    raw.parse::<i64>()
        .map(|v| v.max(0) as usize)
        .unwrap_or(DEFAULT_N)
}

/// Starter-set share from `DM_SHADER_SAMPLE_FIRST` (default 200).
pub fn first_size(env: &EnvOverlay) -> usize {
    let raw = env.get(FIRST_ENV).map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return DEFAULT_FIRST;
    }
    raw.parse::<i64>()
        .map(|v| v.max(0) as usize)
        .unwrap_or(DEFAULT_FIRST)
}

fn is_hex16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_hex12(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Read starter-set keys from `shader_first.tsv` in order, deduplicated.
pub fn read_first_keys(path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for ln in text.lines() {
        if ln.starts_with('#') {
            continue;
        }
        let k = ln.split('\t').next().unwrap_or("").trim();
        if !is_hex16(k) || !seen.insert(k.to_owned()) {
            continue;
        }
        out.push(k.to_owned());
    }
    out
}

/// `(key, stage_byte, total_spirv_bytes)` of every entry in a [`VkLibrary`].
pub fn library_infos(lib: &VkLibrary) -> Result<Vec<(String, u8, u64)>> {
    let mut out = Vec::with_capacity(lib.ne);
    for i in 0..lib.ne {
        let e = lib.read_entry_raw(i)?;
        let key = u64::from_le_bytes([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7]]);
        let stage = e[16];
        let mc = e[17] as usize;
        let m0 = u32::from_le_bytes([e[20], e[21], e[22], e[23]]) as usize;
        let end = (m0 + mc).min(lib.nm);
        let mut size = 0u64;
        for j in m0..end {
            let m = lib.read_mod_raw(j)?;
            let mod_sz = u32::from_le_bytes([m[4], m[5], m[6], m[7]]);
            size = size.saturating_add(u64::from(mod_sz));
        }
        out.push((format!("{key:016x}"), stage, size));
    }
    Ok(out)
}

/// Group entries into `(stage, size_class)` strata using median and 90th percentile quantiles.
pub fn strata(infos: &[(String, u8, u64)]) -> BTreeMap<(u8, u8), Vec<String>> {
    let mut sizes: Vec<u64> = infos.iter().map(|(_, _, s)| *s).collect();
    sizes.sort_unstable();
    let lo = if sizes.is_empty() {
        0
    } else {
        sizes[sizes.len() / 2]
    };
    let hi = if sizes.is_empty() {
        0
    } else {
        sizes[(sizes.len() - 1).min(sizes.len() * 9 / 10)]
    };
    let mut out: BTreeMap<(u8, u8), Vec<String>> = BTreeMap::new();
    for (k, st, s) in infos {
        let cls = if *s < lo {
            0
        } else if *s < hi {
            1
        } else {
            2
        };
        out.entry((*st, cls)).or_default().push(k.clone());
    }
    out
}

/// Stratified sqrt-weighted sample matching `shader_sample.py::pick_sample`.
pub fn pick_sample(infos: &[(String, u8, u64)], n: usize, seed: i64) -> Vec<String> {
    let st = strata(infos);
    let names: Vec<(u8, u8)> = st.keys().copied().collect();
    let total_avail: usize = st.values().map(Vec::len).sum();
    let n = n.min(total_avail);
    if n == 0 {
        return Vec::new();
    }
    let mut rng = PyRandom::seed_i64(seed);
    let mut want: BTreeMap<(u8, u8), usize> = names
        .iter()
        .map(|&s| {
            let base = if n >= names.len() { 1 } else { 0 };
            (s, st[&s].len().min(base))
        })
        .collect();
    let mut left: usize = n.saturating_sub(want.values().sum::<usize>());
    let w: BTreeMap<(u8, u8), f64> = names
        .iter()
        .map(|&s| (s, (st[&s].len() as f64).sqrt()))
        .collect();

    while left > 0 {
        let room: Vec<(u8, u8)> = names
            .iter()
            .copied()
            .filter(|s| want[s] < st[s].len())
            .collect();
        if room.is_empty() {
            break;
        }
        let tot: f64 = room.iter().map(|s| w[s]).sum();
        let quota: BTreeMap<(u8, u8), f64> = room
            .iter()
            .map(|&s| (s, (left as f64) * w[&s] / tot))
            .collect();
        let mut add: BTreeMap<(u8, u8), usize> = room
            .iter()
            .map(|&s| {
                let q = quota[&s] as usize;
                (s, q.min(st[&s].len() - want[&s]))
            })
            .collect();
        let mut rest = left.saturating_sub(add.values().sum::<usize>());
        let mut by_rem = room.clone();
        by_rem.sort_by(|a, b| {
            let ra = quota[a] - (quota[a] as usize as f64);
            let rb = quota[b] - (quota[b] as usize as f64);
            rb.total_cmp(&ra).then_with(|| a.cmp(b))
        });
        for s in by_rem {
            if rest == 0 {
                break;
            }
            if want[&s] + add[&s] < st[&s].len() {
                if let Some(v) = add.get_mut(&s) {
                    *v += 1;
                }
                rest -= 1;
            }
        }
        for s in &room {
            if let Some(v) = want.get_mut(s) {
                *v += add[s];
            }
        }
        left = n.saturating_sub(want.values().sum::<usize>());
    }

    let mut out = Vec::with_capacity(n);
    for s in names {
        let mut pool = st[&s].clone();
        pool.sort();
        out.extend(rng.sample(&pool, want[&s]));
    }
    out.sort();
    out
}

/// Split drawn keys into `(starter_in_order, random_sorted)`.
pub fn draw_parts(
    infos: &[(String, u8, u64)],
    n: usize,
    n_first: usize,
    first_keys: &[String],
    seed: i64,
) -> (Vec<String>, Vec<String>) {
    let have: HashSet<&str> = infos.iter().map(|(k, _, _)| k.as_str()).collect();
    let mut taken = Vec::new();
    let mut t = HashSet::new();
    let cap = n_first.min(n);
    for k in first_keys {
        if taken.len() >= cap {
            break;
        }
        if have.contains(k.as_str()) && t.insert(k.clone()) {
            taken.push(k.clone());
        }
    }
    let others: Vec<(String, u8, u64)> = infos
        .iter()
        .filter(|(k, _, _)| !t.contains(k))
        .cloned()
        .collect();
    let rest = pick_sample(&others, n.saturating_sub(taken.len()), seed);
    (taken, rest)
}

/// Draw `(sorted_keys, count_from_starter)`.
pub fn draw(
    infos: &[(String, u8, u64)],
    n: usize,
    n_first: usize,
    first_keys: &[String],
    seed: i64,
) -> (Vec<String>, usize) {
    let (taken, rest) = draw_parts(infos, n, n_first, first_keys, seed);
    let nf = taken.len();
    let mut all = taken;
    all.extend(rest);
    all.sort();
    (all, nf)
}

/// Read bidirectional `{key: sorted_partners}` from `shader_pairs.tsv` and `pso_pairs.tsv`.
pub fn read_pairs(prof: &Path, keys: &HashSet<String>) -> BTreeMap<String, Vec<String>> {
    let mut sets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for t in ["shader_pairs.tsv", "pso_pairs.tsv"] {
        let f = prof.join(t);
        let Ok(bytes) = fs::read(&f) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for ln in text.lines() {
            if ln.starts_with('#') {
                continue;
            }
            let mut it = ln.split_whitespace();
            if let (Some(a), Some(b)) = (it.next(), it.next()) {
                if keys.contains(a) {
                    sets.entry(a.to_owned()).or_default().insert(b.to_owned());
                }
                if keys.contains(b) {
                    sets.entry(b.to_owned()).or_default().insert(a.to_owned());
                }
            }
        }
    }
    sets.into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect()
}

/// Expand vertex shaders in `sample` with their paired pixel mates, dropping any vertex
/// shader exceeding `limit` mates.
pub fn with_mates(
    sample: &[String],
    infos: &[(String, u8, u64)],
    pairs: &BTreeMap<String, Vec<String>>,
    limit: usize,
) -> (Vec<String>, Vec<String>) {
    let stage: HashMap<&str, u8> = infos.iter().map(|(k, s, _)| (k.as_str(), *s)).collect();
    let mut out: BTreeSet<String> = sample.iter().cloned().collect();
    let mut dropped = Vec::new();
    for k in sample {
        let ks = stage.get(k.as_str()).copied();
        let p: Vec<&String> = pairs
            .get(k)
            .map(|list| {
                list.iter()
                    .filter(|x| stage.get(x.as_str()).is_some_and(|xs| Some(*xs) != ks))
                    .collect()
            })
            .unwrap_or_default();
        if p.len() > limit {
            out.remove(k);
            dropped.push(k.clone());
        } else if ks == Some(VERTEX) {
            for x in p {
                out.insert(x.clone());
            }
        }
    }
    (out.into_iter().collect(), dropped)
}

/// Draw result from [`draw_capped`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CappedDraw {
    pub sample: Vec<String>,
    pub from_first: usize,
    pub from_random: usize,
    pub keys: Vec<String>,
    pub dropped: Vec<String>,
}

/// Draw sample capped to `n` total translated shaders including paired pixel mates.
pub fn draw_capped(
    infos: &[(String, u8, u64)],
    pairs: &BTreeMap<String, Vec<String>>,
    n: usize,
    n_first: usize,
    first_keys: &[String],
    seed: i64,
    limit: usize,
) -> CappedDraw {
    let (taken, rest) = draw_parts(infos, n, n_first, first_keys, seed);
    let mut chosen: BTreeSet<String> = BTreeSet::new();
    let mut dropped: Vec<String> = Vec::new();

    let mut take = |order: &[String]| -> (Vec<String>, bool) {
        let mut got = Vec::new();
        for k in order {
            let (u, d) = with_mates(std::slice::from_ref(k), infos, pairs, limit);
            if !d.is_empty() {
                dropped.extend(d);
                continue;
            }
            let added = u.iter().filter(|x| !chosen.contains(*x)).count();
            if chosen.len() + added > n {
                return (got, false);
            }
            chosen.extend(u);
            got.push(k.clone());
        }
        (got, true)
    };

    let (first, whole) = take(&taken);
    let rnd = if whole {
        let mut order = rest;
        order.sort();
        let mut rng = PyRandom::seed_i64(seed);
        rng.shuffle(&mut order);
        take(&order).0
    } else {
        Vec::new()
    };

    let from_first = first.len();
    let from_random = rnd.len();
    let mut sample = first;
    sample.extend(rnd);
    sample.sort();
    dropped.sort();
    CappedDraw {
        sample,
        from_first,
        from_random,
        keys: chosen.into_iter().collect(),
        dropped,
    }
}

/// Compare entry hashes between `old` and `new_path` for `keys`.
#[allow(clippy::type_complexity)]
pub fn compare(
    old: &VkLibrary,
    new_path: &Path,
    keys: &[String],
    vk: &VkAbi,
) -> Result<(Vec<String>, Vec<String>, (u16, u16))> {
    let new_lib = VkLibrary::open(new_path, vk)?;
    let mut same = Vec::new();
    let mut diff = Vec::new();
    for k in keys {
        let Some(&io) = old.index.get(k) else {
            continue;
        };
        let Ok((_, ho, _)) = old.hash_of(io, vk) else {
            diff.push(k.clone());
            continue;
        };
        let hn = new_lib
            .index
            .get(k)
            .and_then(|&idx| new_lib.hash_of(idx, vk).ok())
            .map(|(_, h, _)| h);
        if hn.as_deref() == Some(ho.as_str()) {
            same.push(k.clone());
        } else {
            diff.push(k.clone());
        }
    }
    let mut checked = same;
    checked.extend(diff.iter().cloned());
    checked.sort();
    diff.sort();
    Ok((checked, diff, (new_lib.sg, new_lib.sa)))
}

/// Validate that an older library belongs to `game`, matches `abi` (or `same_abis`), and `inputs`.
pub fn header_problem(
    old: &VkLibrary,
    game: &str,
    inputs: &str,
    abi: &str,
    same_abis: &[String],
) -> Option<String> {
    if old.game != game {
        return Some(format!("the library is of {}, not {game}", old.game));
    }
    if old.abi != abi && !same_abis.iter().any(|a| a == &old.abi) {
        let shown = if old.abi.is_empty() {
            "(none)"
        } else {
            &old.abi
        };
        return Some(format!("its ABI {shown} is not this APK's {abi}"));
    }
    if old.inputs != inputs {
        return Some(format!(
            "its inputs {} are not the profile's {inputs}",
            old.inputs
        ));
    }
    None
}

/// Default path to `dm/gfx/vk_android/vka_known_transitions.tsv`.
pub fn default_known_file() -> PathBuf {
    chain::default_gfx_dir().join("vk_android/vka_known_transitions.tsv")
}

/// Parse `{(old_vk_chain, new_vk_chain)}` from `vka_known_transitions.tsv`.
pub fn known_transitions(path: &Path) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let Ok(text) = fs::read_to_string(path) else {
        return out;
    };
    for ln in text.lines() {
        if ln.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = ln.split('\t').collect();
        if cols.len() >= 2 && is_hex12(cols[0]) && is_hex12(cols[1]) {
            out.insert((cols[0].to_owned(), cols[1].to_owned()));
        }
    }
    out
}

fn utc_date_yyyy_mm_dd(when_secs: Option<i64>) -> String {
    let secs = when_secs.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    });
    // Civil date from Unix days (Howard Hinnant algorithm, UTC).
    let z = secs.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

pub fn known_record(
    old_version: &str,
    from_chain: &str,
    version: &str,
    when_secs: Option<i64>,
) -> Value {
    json!({
        "date": utc_date_yyyy_mm_dd(when_secs),
        "from_chain": from_chain,
        "kind": "known-transition",
        "mismatches": 0,
        "old": old_version,
        "sample": 0,
        "version": version,
    })
}

pub fn keep_record(
    old_version: &str,
    version: &str,
    n: usize,
    requested: usize,
    seed: i64,
    diff: usize,
    when_secs: Option<i64>,
) -> Value {
    json!({
        "date": utc_date_yyyy_mm_dd(when_secs),
        "kind": "sampled-keep",
        "mismatches": diff,
        "old": old_version,
        "requested": requested,
        "sample": n,
        "seed": seed,
        "version": version,
    })
}

fn pad_ascii(val: &str, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    let b = val.as_bytes();
    let n = b.len().min(len);
    out[..n].copy_from_slice(&b[..n]);
    out
}

/// Copy `src` to `dst` with header `version`, `abi`, and `chain` rewritten, fsynced.
pub fn restamp_copy(src: &Path, dst: &Path, version: &str, abi: &str, chain_s: &str) -> Result<()> {
    let mut a =
        File::open(src).map_err(|e| PolarError::io(format!("opening {}", src.display()), e))?;
    let mut b =
        File::create(dst).map_err(|e| PolarError::io(format!("creating {}", dst.display()), e))?;
    let mut head_in = [0u8; 128];
    a.read_exact(&mut head_in)
        .map_err(|e| PolarError::io(format!("reading header {}", src.display()), e))?;
    let mut h = restamped_header(&head_in, version, abi);
    h[CHAIN_AT..CHAIN_AT + CHAIN_LEN].copy_from_slice(&pad_ascii(chain_s, CHAIN_LEN));
    b.write_all(&h)
        .map_err(|e| PolarError::io(format!("writing header {}", dst.display()), e))?;

    let mut buf = vec![0u8; 1 << 22];
    loop {
        let n = a
            .read(&mut buf)
            .map_err(|e| PolarError::io(format!("reading {}", src.display()), e))?;
        if n == 0 {
            break;
        }
        b.write_all(&buf[..n])
            .map_err(|e| PolarError::io(format!("writing {}", dst.display()), e))?;
    }
    b.flush()
        .map_err(|e| PolarError::io(format!("flushing {}", dst.display()), e))?;
    b.sync_all()
        .map_err(|e| PolarError::io(format!("syncing {}", dst.display()), e))?;
    Ok(())
}

fn write_sorted_json_line(path: &Path, val: &Value) -> Result<()> {
    let sorted = sort_json(val);
    let mut text = serde_json::to_string(&sorted)
        .map_err(|e| PolarError::InvalidInput(format!("serializing json: {e}")))?;
    text.push('\n');
    fs::write(path, text).map_err(|e| PolarError::io(format!("writing {}", path.display()), e))
}

fn write_sorted_json_atomic(path: &Path, val: &Value) -> Result<()> {
    let tmp = path.with_file_name(format!(
        "{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("out")
    ));
    write_sorted_json_line(&tmp, val)?;
    fs::rename(&tmp, path).map_err(|e| PolarError::io(format!("renaming {}", path.display()), e))
}

fn sort_json(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                if let Some(val) = m.get(k) {
                    out.insert(k.clone(), sort_json(val));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sort_json).collect()),
        other => other.clone(),
    }
}

/// Copy & restamp `v-<old_version>/dmsh_vk.lib` into `v-<version>/` atomically.
pub fn accept(
    shaders: &Path,
    old_version: &str,
    version: &str,
    abi: &str,
    chain_s: &str,
    record: &Value,
) -> Result<bool> {
    let src = shaders.join(format!("v-{old_version}"));
    let want = shaders.join(format!("v-{version}"));
    let tmp = shaders.join(format!(".restamp-{version}"));
    if want.join("dmsh_vk.lib").is_file() {
        return Ok(false);
    }
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp)
        .map_err(|e| PolarError::io(format!("creating {}", tmp.display()), e))?;
    let res = (|| -> Result<bool> {
        restamp_copy(
            &src.join("dmsh_vk.lib"),
            &tmp.join("dmsh_vk.lib"),
            version,
            abi,
            chain_s,
        )?;
        let src_inputs = src.join("inputs.tsv");
        if src_inputs.is_file() {
            fs::copy(&src_inputs, tmp.join("inputs.tsv"))
                .map_err(|e| PolarError::io("copying inputs.tsv", e))?;
        }
        write_sorted_json_line(&tmp.join(KEEP_FILE), record)?;
        if want.is_dir() && fs::read_dir(&want).is_ok_and(|mut r| r.next().is_none()) {
            let _ = fs::remove_dir(&want);
        }
        fs::rename(&tmp, &want)
            .map_err(|e| PolarError::io(format!("renaming {}", want.display()), e))?;
        Ok(true)
    })();
    if res.is_err() {
        let _ = fs::remove_dir_all(&tmp);
    }
    res
}

/// Rewrite header `chain`, `version`, and `abi` fields in-place and fsync.
pub fn write_fields(lib: &Path, version: &str, abi: &str, chain_s: &str) -> Result<()> {
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(lib)
        .map_err(|e| PolarError::io(format!("opening {}", lib.display()), e))?;
    for (at, ln, val) in [
        (CHAIN_AT as u64, CHAIN_LEN, chain_s),
        (24u64, 16usize, version),
        (116u64, 12usize, abi),
    ] {
        f.seek(SeekFrom::Start(at))
            .map_err(|e| PolarError::io(format!("seeking {}", lib.display()), e))?;
        f.write_all(&pad_ascii(val, ln))
            .map_err(|e| PolarError::io(format!("writing {}", lib.display()), e))?;
    }
    f.flush()
        .map_err(|e| PolarError::io(format!("flushing {}", lib.display()), e))?;
    f.sync_all()
        .map_err(|e| PolarError::io(format!("syncing {}", lib.display()), e))?;
    Ok(())
}

/// Move `v-<old_version>` to `v-<version>` in-place for a known transition, with rollback on failure.
pub fn known_move(
    shaders: &Path,
    old_version: &str,
    version: &str,
    abi: &str,
    chain_s: &str,
    record: &Value,
    vk: &VkAbi,
) -> Result<bool> {
    let src = shaders.join(format!("v-{old_version}"));
    let want = shaders.join(format!("v-{version}"));
    let mid = shaders.join(format!("{KNOWN_DIR}{version}"));
    if want.join("dmsh_vk.lib").is_file() || mid.exists() {
        return Ok(false);
    }
    if want.is_dir() && fs::remove_dir(&want).is_err() {
        return Ok(false);
    }
    let (old_v, old_abi, old_chain) = {
        let old = VkLibrary::open(src.join("dmsh_vk.lib"), vk)?;
        (old.version.clone(), old.abi.clone(), old.chain.clone())
    };
    let from_chain = record
        .get("from_chain")
        .and_then(Value::as_str)
        .unwrap_or("");
    let journal_text = format!(
        "{old_version}\t{from_chain}\t{}\t{}\t{version}\t{abi}\t{chain_s}\n",
        if old_abi.is_empty() { "-" } else { &old_abi },
        if old_chain.is_empty() {
            "-"
        } else {
            &old_chain
        }
    );
    fs::write(src.join(KNOWN_JOURNAL), journal_text)
        .map_err(|e| PolarError::io("writing known-move.txt", e))?;
    if fs::rename(&src, &mid).is_err() {
        let _ = fs::remove_file(src.join(KNOWN_JOURNAL));
        return Ok(false);
    }
    let step = (|| -> Result<()> {
        write_fields(&mid.join("dmsh_vk.lib"), version, abi, chain_s)?;
        write_sorted_json_line(&mid.join(KEEP_FILE), record)?;
        let _ = fs::remove_file(mid.join(KNOWN_JOURNAL));
        fs::rename(&mid, &want)
            .map_err(|e| PolarError::io(format!("renaming {}", want.display()), e))?;
        Ok(())
    })();
    if step.is_err() {
        let _ = write_fields(&mid.join("dmsh_vk.lib"), &old_v, &old_abi, &old_chain);
        let _ = fs::remove_file(mid.join(KEEP_FILE));
        let _ = fs::remove_file(mid.join(KNOWN_JOURNAL));
        let _ = fs::rename(&mid, &src);
        return Ok(false);
    }
    Ok(true)
}

pub fn result_path(shaders: &Path, version: &str) -> PathBuf {
    shaders.join(format!(".sample-{version}.json"))
}

pub fn write_result(shaders: &Path, version: &str, rec: &Value) -> Result<()> {
    write_sorted_json_atomic(&result_path(shaders, version), rec)
}

/// Verdict decision: `("accept" | "different" | "few", reason)`.
pub fn decide(checked: &[String], diff: &[String], requested: usize) -> (&'static str, String) {
    if !diff.is_empty() {
        return (
            "different",
            format!("{} of {} shaders differ", diff.len(), checked.len()),
        );
    }
    let min_req = ((requested as f64) * MIN_SHARE).ceil() as usize;
    if checked.is_empty() || checked.len() < min_req.max(1) {
        return (
            "few",
            format!(
                "only {} of {requested} shaders could be checked",
                checked.len()
            ),
        );
    }
    ("accept", String::new())
}

/// Read `<vdir>/verified.tsv`.
pub fn read_verified(vdir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(vdir.join(VERIFIED)) else {
        return out;
    };
    for ln in text.lines() {
        let cols: Vec<&str> = ln.split('\t').collect();
        if cols.len() == 2 && cols[0].len() == 16 && (cols[1] == "same" || cols[1] == "diff") {
            out.insert(cols[0].to_owned(), cols[1].to_owned());
        }
    }
    out
}

/// Compare newly built layer entries against a kept library and update `verified.tsv` + `verify.json`.
pub fn record_verify(
    root: &Path,
    version: &str,
    kept_lib: &Path,
    layer_lib: &Path,
) -> Result<String> {
    let repo = chain::default_repo_root();
    let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h"))?;
    let vdir = root.join("lib").join(format!("v-{version}"));
    let mut done = read_verified(&vdir);

    let kept = VkLibrary::open(kept_lib, &vk)?;
    let layer = VkLibrary::open(layer_lib, &vk)?;
    let mut new_rows: Vec<(String, &'static str)> = Vec::new();
    let mut layer_keys: Vec<(&String, &usize)> = layer.index.iter().collect();
    layer_keys.sort_by(|a, b| a.0.cmp(b.0));

    for (k, &idx_n) in layer_keys {
        if done.contains_key(k) {
            continue;
        }
        let Some(&idx_k) = kept.index.get(k) else {
            continue;
        };
        let hn = layer.hash_of(idx_n, &vk).ok().map(|(_, h, _)| h);
        let hk = kept.hash_of(idx_k, &vk).ok().map(|(_, h, _)| h);
        let st = if hn.is_some() && hn == hk {
            "same"
        } else {
            "diff"
        };
        new_rows.push((k.clone(), st));
    }
    for (k, v) in new_rows {
        done.insert(k, v.to_owned());
    }

    fs::create_dir_all(&vdir)
        .map_err(|e| PolarError::io(format!("creating {}", vdir.display()), e))?;
    let mut body = String::new();
    for (k, v) in &done {
        body.push_str(k);
        body.push('\t');
        body.push_str(v);
        body.push('\n');
    }
    let tmp_v = vdir.join(format!("{VERIFIED}.tmp"));
    fs::write(&tmp_v, body).map_err(|e| PolarError::io("writing verified.tsv.tmp", e))?;
    fs::rename(&tmp_v, vdir.join(VERIFIED))
        .map_err(|e| PolarError::io("renaming verified.tsv", e))?;

    let n_same = done.values().filter(|v| v.as_str() == "same").count();
    let n_diff = done.values().filter(|v| v.as_str() == "diff").count();
    let vj = format!("{{\"verified\": {n_same}, \"mismatched\": {n_diff}}}\n");
    let tmp_j = vdir.join(format!("{VERIFY_JSON}.tmp"));
    fs::write(&tmp_j, vj).map_err(|e| PolarError::io("writing verify.json.tmp", e))?;
    fs::rename(&tmp_j, vdir.join(VERIFY_JSON))
        .map_err(|e| PolarError::io("renaming verify.json", e))?;

    let mut line = format!(
        "sampled keep verify: {n_same} of {} played shaders identical",
        n_same + n_diff
    );
    if n_diff > 0 {
        line.push_str(&format!(", {n_diff} differ (the layer's entries are used)"));
    }
    Ok(line)
}

/// Deterministic 31-bit seed for one older library and these tools.
pub fn stable_seed(game_id: &str, old_version: &str, version: &str, chain_s: &str) -> i64 {
    let mut h = Sha256::new();
    h.update(format!("sampled-keep\0{game_id}\0{old_version}\0{version}\0{chain_s}").as_bytes());
    let d = h.finalize();
    let v = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) & 0x7fff_ffff;
    i64::from(v)
}

/// `[spec, size, mtime_ns]` of the nearest existing ancestor of `spec`, or `[spec]`.
pub fn file_stamp(spec: Option<&str>) -> Value {
    let Some(s) = spec else {
        return json!([""]);
    };
    if s.is_empty() {
        return json!([""]);
    }
    let p = Path::new(s);
    for anc in p.ancestors() {
        if let Ok(meta) = fs::metadata(anc) {
            let mtime_ns = meta
                .mtime()
                .saturating_mul(1_000_000_000)
                .saturating_add(meta.mtime_nsec());
            return json!([s, meta.len(), mtime_ns]);
        }
    }
    json!([s])
}

/// Build the `resume.json` key object.
#[allow(clippy::too_many_arguments)]
pub fn resume_key(
    game_id: &str,
    old_version: &str,
    version: &str,
    chain_s: &str,
    inputs: &str,
    abi: &str,
    rom: &str,
    main_spec: Option<&str>,
    n: usize,
    n_first: usize,
    seed: i64,
    keys: &[String],
) -> Value {
    let mut sorted = keys.to_vec();
    sorted.sort();
    let mut h = Sha256::new();
    h.update(sorted.join("\n").as_bytes());
    let kd = hex_lower(&h.finalize()[..8]);
    json!({
        "abi": abi,
        "chain": chain_s,
        "count": keys.len(),
        "files": [file_stamp(Some(rom)), file_stamp(main_spec)],
        "first": n_first,
        "format": RESUME_FORMAT,
        "game": game_id,
        "inputs": inputs,
        "keys": kd,
        "n": n,
        "old": old_version,
        "seed": seed,
        "version": version,
    })
}

/// Count how many of `keys` already have `<work>/layer/lib/v-*/results/<key>.r`.
pub fn reused_results(work: &Path, keys: &[String]) -> usize {
    let key_set: HashSet<&str> = keys.iter().map(String::as_str).collect();
    let lib_dir = work.join("layer/lib");
    let Ok(rd) = fs::read_dir(&lib_dir) else {
        return 0;
    };
    let mut count = 0usize;
    for ent in rd.flatten() {
        let name = ent.file_name();
        if !name.to_string_lossy().starts_with("v-") {
            continue;
        }
        let Ok(res_rd) = fs::read_dir(ent.path().join("results")) else {
            continue;
        };
        for rf in res_rd.flatten() {
            let fname = rf.file_name();
            let s = fname.to_string_lossy();
            if let Some(k) = s.strip_suffix(".r") {
                if key_set.contains(k) {
                    count += 1;
                }
            }
        }
    }
    count
}

/// Prepare `<work>` for a run: returns `true` if reusing an earlier stopped run's layer.
pub fn prepare_resume(work: &Path, key: &Value) -> Result<bool> {
    fs::create_dir_all(work)
        .map_err(|e| PolarError::io(format!("creating {}", work.display()), e))?;
    let _ = fs::remove_file(work.join(STOPPED_FILE));
    let existing: Option<Value> = fs::read_to_string(work.join(RESUME_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    if existing.as_ref() == Some(key) && work.join("layer").is_dir() {
        return Ok(true);
    }
    let _ = fs::remove_dir_all(work.join("layer"));
    write_sorted_json_atomic(&work.join(RESUME_FILE), key)?;
    Ok(false)
}

/// Clean up `<work>/layer`, `resume.json`, `stopped.json`, and `progress.json` after a verdict.
pub fn clear_resume(work: &Path) {
    let _ = fs::remove_dir_all(work.join("layer"));
    for f in [RESUME_FILE, STOPPED_FILE, PROGRESS_FILE] {
        let _ = fs::remove_file(work.join(f));
    }
}

/// Read `DMSH_CHAIN` from `dm/gfx/nvn/dmsh_chain.h`.
pub fn chain_of_tree(gfx_dir: &Path) -> String {
    chain::committed_version(&gfx_dir.join("nvn/dmsh_chain.h"), "DMSH_CHAIN").unwrap_or_default()
}

/// Temporary profile folder for `shader_sample` translation (`TMPDIR/shader_sample_<game_id>`).
pub fn tmp_work_dir(game_id: &str) -> PathBuf {
    std::env::temp_dir().join(format!("shader_sample_{game_id}"))
}

/// Background progress file writer matching `shader_sample.py::Progress`.
pub struct ProgressTicker {
    work: PathBuf,
    root: PathBuf,
    total: usize,
    reused: usize,
    phase: Arc<Mutex<&'static str>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ProgressTicker {
    pub fn new(work: PathBuf, root: PathBuf, total: usize, reused: usize) -> Self {
        Self {
            work,
            root,
            total,
            reused,
            phase: Arc::new(Mutex::new("seed")),
            stop: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }

    pub fn set_phase(&self, phase: &'static str) {
        if let Ok(mut g) = self.phase.lock() {
            *g = phase;
        }
    }

    pub fn write_once(&self) {
        let phase = self.phase.lock().map(|g| *g).unwrap_or("seed");
        write_progress_file(&self.work, &self.root, self.total, self.reused, phase);
    }

    pub fn start(&mut self) {
        let work = self.work.clone();
        let root = self.root.clone();
        let total = self.total;
        let reused = self.reused;
        let phase = Arc::clone(&self.phase);
        let stop = Arc::clone(&self.stop);
        self.handle = Some(thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let ph = phase.lock().map(|g| *g).unwrap_or("seed");
                write_progress_file(&work, &root, total, reused, ph);
                for _ in 0..30 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }));
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn write_progress_file(work: &Path, root: &Path, total: usize, reused: usize, phase: &str) {
    let count = if phase == "seed" {
        fs::read_dir(root.join("req"))
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("ctl"))
                    .count()
            })
            .unwrap_or(0)
    } else {
        fs::read_dir(root.join("lib"))
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with("v-"))
                    .map(|e| {
                        fs::read_dir(e.path().join("results"))
                            .map(|rr| {
                                rr.flatten()
                                    .filter(|r| {
                                        r.path().extension().and_then(|x| x.to_str()) == Some("r")
                                    })
                                    .count()
                            })
                            .unwrap_or(0)
                    })
                    .sum()
            })
            .unwrap_or(0)
    };
    let done = count.min(total);
    let body = if reused > 0 {
        format!(
            "{{\"phase\": \"{phase}\", \"done\": {done}, \"total\": {total}, \"reused\": {reused}}}\n"
        )
    } else {
        format!("{{\"phase\": \"{phase}\", \"done\": {done}, \"total\": {total}}}\n")
    };
    let p = work.join(PROGRESS_FILE);
    let tmp = p.with_file_name(format!("{PROGRESS_FILE}.tmp"));
    if fs::write(&tmp, body).is_ok() {
        let _ = fs::rename(&tmp, &p);
    }
}

/// Filter `shader_map.tsv` rows whose source is a RomFS file.
pub fn rom_sources(game: &Game, keys: &HashSet<String>) -> Result<HashMap<String, String>> {
    let src = seed::read_sources(&game.table("shader_map.tsv"), keys)?;
    Ok(src
        .into_iter()
        .filter(|(_, s)| s.starts_with('/') && !seed::is_not_romfs(s))
        .collect())
}

/// Default translation hook: seeds `work/layer` and runs `layer::run_cli` in-process.
#[allow(clippy::too_many_arguments)]
pub fn translate(
    game: &Game,
    work: &Path,
    keys: &[String],
    infos: &[(String, u8, u64)],
    rom: &str,
    main_spec: Option<&str>,
    jobs: usize,
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<(Option<PathBuf>, i32, usize)> {
    let root = work.join("layer");
    fs::create_dir_all(&root)
        .map_err(|e| PolarError::io(format!("creating {}", root.display()), e))?;
    let stage: HashMap<&str, u8> = infos.iter().map(|(k, s, _)| (k.as_str(), *s)).collect();
    let first_path = work.join("first.tsv");
    let mut first_body = String::new();
    for k in keys {
        let st = stage.get(k.as_str()).copied().unwrap_or(0);
        first_body.push_str(&format!("{k}\t{st}\n"));
    }
    fs::write(&first_path, first_body)
        .map_err(|e| PolarError::io(format!("writing {}", first_path.display()), e))?;

    let mut ticker = ProgressTicker::new(
        work.to_path_buf(),
        root.clone(),
        keys.len(),
        reused_results(work, keys),
    );
    ticker.start();

    let res = (|| -> Result<i32> {
        ticker.set_phase("seed");
        seed::seed(
            game,
            &root,
            &first_path,
            rom,
            main_spec,
            None,
            false,
            jobs,
            env,
            log,
            cancel,
        )?;
        ticker.set_phase("translate");
        let mut layer_env = env.clone();
        if layer_env
            .get("DMSH_VK_BATCH")
            .is_none_or(|v| v.trim().is_empty())
        {
            layer_env.set("DMSH_VK_BATCH", BATCH.to_string());
        }
        let layer_args = vec![
            "--game".to_owned(),
            game.id.clone(),
            "--root".to_owned(),
            root.display().to_string(),
            "--work".to_owned(),
            tmp_work_dir(&game.id).display().to_string(),
            "--build".to_owned(),
            "--batch".to_owned(),
            "1000000".to_owned(),
        ];
        layer::run_cli(&layer_args, &layer_env, log, cancel)
    })();
    ticker.stop();

    let rc = match res {
        Ok(c) => c,
        Err(e) if e.is_interrupted() => INTERRUPTED,
        Err(e) => return Err(e),
    };
    let gfx = chain::default_gfx_dir();
    let ver = layer::chain_version(&gfx).unwrap_or_default();
    let lib_path = root
        .join("lib")
        .join(format!("v-{ver}"))
        .join("dmsh_vk.lib");
    let nreq = fs::read_dir(root.join("req"))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("ctl"))
                .count()
        })
        .unwrap_or(0);
    Ok((lib_path.is_file().then_some(lib_path), rc, nreq))
}

/// Configuration for [`run_with_translator`].
pub struct SampleRunConfig<'a> {
    pub game: &'a Game,
    pub pack: &'a Path,
    pub old_version: &'a str,
    pub abi: &'a str,
    pub inputs: &'a str,
    pub work: &'a Path,
    pub rom: &'a str,
    pub main_spec: Option<&'a str>,
    pub n: usize,
    pub n_first: usize,
    pub seed: Option<i64>,
    pub jobs: usize,
    pub same_abis: Vec<String>,
    pub known_path: PathBuf,
}

/// Run the full sampled-keep check with a custom translator closure (unit-testable without
/// game dumps or `.NET`), matching `shader_sample.py::run`.
pub fn run_with_translator<F>(
    cfg: &SampleRunConfig<'_>,
    log: &LogSink,
    cancel: &CancelToken,
    mut translate_fn: F,
) -> Result<(i32, Value)>
where
    F: FnMut(
        &Game,
        &Path,
        &[String],
        &[(String, u8, u64)],
        &str,
        Option<&str>,
        usize,
    ) -> Result<(Option<PathBuf>, i32, usize)>,
{
    let gfx = chain::default_gfx_dir();
    let vk = VkAbi::load(gfx.join("nvn/dmsh_abi_vk.h"))?;
    let version = layer::chain_version(&gfx).unwrap_or_default();
    let tree_chain = chain_of_tree(&gfx);
    let seed_val = cfg
        .seed
        .unwrap_or_else(|| stable_seed(&cfg.game.id, cfg.old_version, &version, &tree_chain));
    let shaders = cfg.pack.join("shaders");
    let oldlib = shaders
        .join(format!("v-{}", cfg.old_version))
        .join("dmsh_vk.lib");

    let mut rec = json!({
        "kind": "sampled-keep",
        "old": cfg.old_version,
        "version": version,
        "seed": seed_val,
        "requested": 0,
        "sample": 0,
        "mismatches": 0,
        "accepted": false,
        "why": "",
    });
    let mut decided = false;

    let mut finish_verdict = |code: i32, why: &str, rec: &mut Value| -> Result<(i32, Value)> {
        if let Some(m) = rec.as_object_mut() {
            m.insert("why".to_owned(), json!(why));
        }
        write_result(&shaders, &version, rec)?;
        decided = true;
        log.emit_line(&format!("sampled keep: {why}"))?;
        Ok((code, rec.clone()))
    };

    let outcome = (|| -> Result<(i32, Value)> {
        let old = match VkLibrary::open(&oldlib, &vk) {
            Ok(lib) => lib,
            Err(e) => {
                return finish_verdict(
                    EXIT_INELIGIBLE,
                    &format!("the older library cannot be read: {e}"),
                    &mut rec,
                );
            }
        };

        if let Some(bad) = header_problem(&old, &cfg.game.id, cfg.inputs, cfg.abi, &cfg.same_abis) {
            return finish_verdict(EXIT_INELIGIBLE, &bad, &mut rec);
        }

        let known = known_transitions(&cfg.known_path);
        if known.contains(&(old.version.clone(), version.clone())) {
            let from_chain = old.version.clone();
            if let Some(m) = rec.as_object_mut() {
                m.insert("kind".to_owned(), json!("known-transition"));
                m.insert("from_chain".to_owned(), json!(from_chain));
            }
            drop(old);
            let krec = known_record(cfg.old_version, &from_chain, &version, None);
            if !known_move(
                &shaders,
                cfg.old_version,
                &version,
                cfg.abi,
                &tree_chain,
                &krec,
                &vk,
            )? {
                return finish_verdict(
                    EXIT_INELIGIBLE,
                    "the known transition could not move the library (left where it was)",
                    &mut rec,
                );
            }
            if let Some(m) = rec.as_object_mut() {
                m.insert("accepted".to_owned(), json!(true));
            }
            return finish_verdict(
                EXIT_ACCEPTED,
                &format!(
                    "known transition {from_chain} to {version}: the library moved in with no sample"
                ),
                &mut rec,
            );
        }

        let all_infos = library_infos(&old)?;
        let all_key_set: HashSet<String> = all_infos.iter().map(|(k, _, _)| k.clone()).collect();
        let srcs = rom_sources(cfg.game, &all_key_set)?;
        let infos: Vec<(String, u8, u64)> = all_infos
            .into_iter()
            .filter(|(k, _, _)| srcs.contains_key(k))
            .collect();
        if infos.is_empty() {
            return finish_verdict(
                EXIT_INELIGIBLE,
                "no shader of the older library is in the game's RomFS files",
                &mut rec,
            );
        }
        let info_keys: HashSet<String> = infos.iter().map(|(k, _, _)| k.clone()).collect();
        let pairs = read_pairs(&cfg.game.dir, &info_keys);
        let first_keys = read_first_keys(&cfg.game.table(FIRST_LIST));
        let drawn = draw_capped(
            &infos,
            &pairs,
            cfg.n,
            cfg.n_first,
            &first_keys,
            seed_val,
            MAX_MATES,
        );
        let drop_note = if drawn.dropped.is_empty() {
            String::new()
        } else {
            format!(
                "; {} vertex shaders left out for their many pairs",
                drawn.dropped.len()
            )
        };
        log.emit_line(&format!(
            "sampled keep: seed {seed_val}, {} from the starter set, {} random, {} in all with the pixel shaders paired with the vertex ones (at most {}), of {} shaders{drop_note}",
            drawn.from_first,
            drawn.from_random,
            drawn.keys.len(),
            cfg.n,
            infos.len()
        ))?;

        if let Some(m) = rec.as_object_mut() {
            m.insert("requested".to_owned(), json!(drawn.sample.len()));
            m.insert("from_first".to_owned(), json!(drawn.from_first));
            m.insert("from_random".to_owned(), json!(drawn.from_random));
            m.insert("total".to_owned(), json!(drawn.keys.len()));
        }

        let rkey = resume_key(
            &cfg.game.id,
            cfg.old_version,
            &version,
            &tree_chain,
            cfg.inputs,
            &old.abi,
            cfg.rom,
            cfg.main_spec,
            cfg.n,
            cfg.n_first,
            seed_val,
            &drawn.keys,
        );
        if prepare_resume(cfg.work, &rkey)? {
            let reused = reused_results(cfg.work, &drawn.keys);
            if let Some(m) = rec.as_object_mut() {
                m.insert("reused".to_owned(), json!(reused));
            }
            log.emit_line(&format!(
                "sampled keep: resuming, {reused} of {} shaders translated by an earlier run that was stopped",
                drawn.keys.len()
            ))?;
        }

        let stopped = |rec: &mut Value| -> Result<(i32, Value)> {
            let done_cnt = reused_results(cfg.work, &drawn.keys);
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let _ = write_sorted_json_atomic(
                &cfg.work.join(STOPPED_FILE),
                &json!({
                    "at_ms": now_ms,
                    "done": done_cnt,
                    "total": drawn.keys.len(),
                }),
            );
            if let Some(m) = rec.as_object_mut() {
                m.insert("why".to_owned(), json!("stopped"));
            }
            log.emit_line(&format!(
                "sampled keep: stopped, no verdict ({done_cnt} of {} shaders translated are kept for the next run)",
                drawn.keys.len()
            ))?;
            Ok((EXIT_STOPPED, rec.clone()))
        };

        if cancel.is_cancelled() {
            return stopped(&mut rec);
        }

        let (new_lib_opt, rc, nreq) = match translate_fn(
            cfg.game,
            cfg.work,
            &drawn.keys,
            &infos,
            cfg.rom,
            cfg.main_spec,
            cfg.jobs,
        ) {
            Ok(v) => v,
            Err(e) if e.is_interrupted() => return stopped(&mut rec),
            Err(e) => return Err(e),
        };
        if rc == INTERRUPTED || cancel.is_cancelled() {
            return stopped(&mut rec);
        }
        let Some(new_lib_path) = new_lib_opt else {
            let code = if rc == 0 { EXIT_INELIGIBLE } else { rc };
            return finish_verdict(
                code,
                &format!("the translation made no library (exit {rc}, {nreq} requests written)"),
                &mut rec,
            );
        };

        let (checked, mut diff, sgsa) = compare(&old, &new_lib_path, &drawn.keys, &vk)?;
        if sgsa != (old.sg, old.sa) {
            let mut merged: BTreeSet<String> = diff.into_iter().collect();
            merged.extend(checked.iter().cloned());
            diff = merged.into_iter().collect();
            log.emit_line(&format!(
                "sampled keep: the new tools answer {:?}, the older library was made for {:?}",
                sgsa,
                (old.sg, old.sa)
            ))?;
        }
        if let Some(m) = rec.as_object_mut() {
            m.insert("sample".to_owned(), json!(checked.len()));
            m.insert("mismatches".to_owned(), json!(diff.len()));
        }

        let (verdict, why) = decide(&checked, &diff, drawn.keys.len());
        if verdict == "different" {
            return finish_verdict(
                EXIT_DIFFERENT,
                &format!(
                    "not accepted: {} of {} checked shaders differ",
                    diff.len(),
                    checked.len()
                ),
                &mut rec,
            );
        }
        if verdict == "few" {
            return finish_verdict(EXIT_INELIGIBLE, &why, &mut rec);
        }

        let krec = keep_record(
            cfg.old_version,
            &version,
            checked.len(),
            drawn.keys.len(),
            seed_val,
            0,
            None,
        );
        if !accept(
            &shaders,
            cfg.old_version,
            &version,
            cfg.abi,
            &tree_chain,
            &krec,
        )? {
            return finish_verdict(
                EXIT_INELIGIBLE,
                "the pack has a library of this version already",
                &mut rec,
            );
        }
        if let Some(m) = rec.as_object_mut() {
            m.insert("accepted".to_owned(), json!(true));
        }
        finish_verdict(
            EXIT_ACCEPTED,
            &format!(
                "sampled keep: {} of {} shaders identical",
                checked.len(),
                checked.len()
            ),
            &mut rec,
        )
    })();

    if decided {
        clear_resume(cfg.work);
    }
    let _ = fs::remove_dir_all(tmp_work_dir(&cfg.game.id));
    outcome
}

/// CLI entrypoint compatible with `dm/gfx/tools/shader_sample.py`.
pub fn run_cli(
    args: &[String],
    env: &EnvOverlay,
    log: &LogSink,
    cancel: &CancelToken,
) -> Result<i32> {
    let mut game_id: Option<String> = None;
    let mut pack: Option<PathBuf> = None;
    let mut old: Option<String> = None;
    let mut same_abis = String::new();
    let mut abi: Option<String> = None;
    let mut inputs: Option<String> = None;
    let mut work: Option<PathBuf> = None;
    let mut romfs: Option<String> = None;
    let mut main_spec: Option<String> = None;
    let mut n_opt: Option<usize> = None;
    let mut first_opt: Option<usize> = None;
    let mut seed_opt: Option<i64> = None;
    let mut jobs: usize = env
        .get("J")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);

    let bad = |msg: String| PolarError::Exit {
        code: 2,
        message: Some(msg),
    };

    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| bad(format!("shader_sample: missing value for {name}")))
        };
        match flag {
            "--game" => game_id = Some(next_val(&mut i, "--game")?),
            "--pack" => pack = Some(PathBuf::from(next_val(&mut i, "--pack")?)),
            "--old" => old = Some(next_val(&mut i, "--old")?),
            "--same-abis" => same_abis = next_val(&mut i, "--same-abis")?,
            "--abi" => abi = Some(next_val(&mut i, "--abi")?),
            "--inputs" => inputs = Some(next_val(&mut i, "--inputs")?),
            "--work" => work = Some(PathBuf::from(next_val(&mut i, "--work")?)),
            "--romfs" => romfs = Some(next_val(&mut i, "--romfs")?),
            "--main" => main_spec = Some(next_val(&mut i, "--main")?),
            "--n" => {
                let raw = next_val(&mut i, "--n")?;
                n_opt = Some(
                    raw.parse::<i64>()
                        .map(|v| v.max(0) as usize)
                        .map_err(|_| bad(format!("shader_sample: invalid --n {raw:?}")))?,
                );
            }
            "--first" => {
                let raw = next_val(&mut i, "--first")?;
                first_opt = Some(
                    raw.parse::<i64>()
                        .map(|v| v.max(0) as usize)
                        .map_err(|_| bad(format!("shader_sample: invalid --first {raw:?}")))?,
                );
            }
            "--seed" => {
                let raw = next_val(&mut i, "--seed")?;
                seed_opt = Some(
                    raw.parse::<i64>()
                        .map_err(|_| bad(format!("shader_sample: invalid --seed {raw:?}")))?,
                );
            }
            "--jobs" => {
                let raw = next_val(&mut i, "--jobs")?;
                jobs = raw
                    .parse::<usize>()
                    .map_err(|_| bad(format!("shader_sample: invalid --jobs {raw:?}")))?
                    .max(1);
            }
            other => {
                return Err(bad(format!("shader_sample: unknown argument {other:?}")));
            }
        }
        i += 1;
    }

    let (
        Some(gid),
        Some(pack_p),
        Some(old_v),
        Some(abi_s),
        Some(inputs_s),
        Some(work_p),
        Some(rom_s),
    ) = (game_id, pack, old, abi, inputs, work, romfs)
    else {
        return Err(bad(
            "shader_sample: --game, --pack, --old, --abi, --inputs, --work, and --romfs are required"
                .to_owned(),
        ));
    };

    let n = n_opt.unwrap_or_else(|| sample_size(env));
    if n == 0 {
        log.emit_line("sampled keep: switched off (DM_SHADER_SAMPLE=0)")?;
        return Ok(EXIT_INELIGIBLE);
    }

    let seed_val = seed_opt.or_else(|| {
        let s = env.get(SEED_ENV)?.trim();
        if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<i64>().ok()
        } else {
            None
        }
    });
    let n_first = first_opt.unwrap_or_else(|| first_size(env));

    let mut run_env = env.clone();
    run_env.set("DM_GAME", &gid);
    let repo_games = game::default_games_dir();
    let g = game::load(Some(&gid), &run_env, &repo_games)?;
    let same_list: Vec<String> = same_abis.split_whitespace().map(str::to_owned).collect();

    let cfg = SampleRunConfig {
        game: &g,
        pack: &pack_p,
        old_version: &old_v,
        abi: &abi_s,
        inputs: &inputs_s,
        work: &work_p,
        rom: &rom_s,
        main_spec: main_spec.as_deref(),
        n,
        n_first,
        seed: seed_val,
        jobs,
        same_abis: same_list,
        known_path: default_known_file(),
    };

    let (code, _) = run_with_translator(
        &cfg,
        log,
        cancel,
        |game_ref, work_dir, keys, infos, rom_arg, main_arg, j| {
            translate(
                game_ref, work_dir, keys, infos, rom_arg, main_arg, j, &run_env, log, cancel,
            )
        },
    )?;
    Ok(code)
}
