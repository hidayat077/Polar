//! Android Vulkan shader library binary reader, entry hashing, delta manifest,
//! and ABI digest (port of `dm/gfx/tools/vk_android_delta.py`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use polar_core::{PolarError, Result};
use rayon::prelude::*;
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::abi::VkAbi;
use crate::borrowed::{build_keys, hex_lower};

pub const MANIFEST_FILE: &str = "vk_delta.tsv";
pub const SELECTED_FILE: &str = "shader_seen.tsv";
pub const HASH_LEN: usize = 16;

/// Offsets inside the 64-byte `dmsh_vk_entry` that store file positions
/// (`mod`, `bind`, `c1_off`, `c1_off_hi`), zeroed for hashing and reused entries.
pub const ENTRY_POS_OFFSETS: [usize; 4] = [20, 24, 44, 56];

/// Byte ranges in the 128-byte header that may differ in `stamp_only` libraries:
/// `vk_chain` (24..40) and `abi` (116..128).
pub const STAMP_FIELDS: [(usize, usize); 2] = [(24, 16), (116, 12)];

pub const MANIFEST_HEAD_TEXT: &str = concat!(
    "# The Android shader library delta manifest (dm/gfx/tools/vk_android_delta.py, android/SHADERS.md#delta-updates): the hash of every shader's library entry in\n",
    "# the version below, from a full Mac build; \"-\" for a shader that did not build. Hashes only. \"from\" rows: shaders a phone with that older library translates\n"
);

#[inline]
fn le_u16(d: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([d[off], d[off + 1]])
}

#[inline]
fn le_u32(d: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([d[off], d[off + 1], d[off + 2], d[off + 3]])
}

#[inline]
fn le_u64(d: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        d[off],
        d[off + 1],
        d[off + 2],
        d[off + 3],
        d[off + 4],
        d[off + 5],
        d[off + 6],
        d[off + 7],
    ])
}

#[inline]
pub fn mod_off(off: u32, off_hi: u16) -> u64 {
    (u64::from(off_hi) << 32) | u64::from(off)
}

#[inline]
pub fn c1_off(entry: &[u8]) -> u64 {
    (u64::from(le_u32(entry, 56)) << 32) | u64::from(le_u32(entry, 44))
}

fn trim_nul_ascii(b: &[u8]) -> String {
    let end = b.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// Pack a 128-byte `dmsh_vk_header` (`vk_android_delta.py::HEAD.pack`).
#[allow(clippy::too_many_arguments)]
pub fn pack_header(
    magic: u32,
    version: u32,
    chain: &str,
    vk_chain: &str,
    game: &str,
    inputs: &str,
    entry_count: u32,
    entry_off: u32,
    bind_count: u32,
    bind_off: u32,
    mod_count: u32,
    mod_off_val: u32,
    blob_off: u64,
    blob_size: u64,
    subgroup_size: u16,
    ssbo_align: u16,
    abi: &str,
) -> [u8; 128] {
    let mut out = [0u8; 128];
    out[0..4].copy_from_slice(&magic.to_le_bytes());
    out[4..8].copy_from_slice(&version.to_le_bytes());
    let copy_pad16 = |dst: &mut [u8], s: &str| {
        let b = s.as_bytes();
        let n = b.len().min(16);
        dst[..n].copy_from_slice(&b[..n]);
    };
    copy_pad16(&mut out[8..24], chain);
    copy_pad16(&mut out[24..40], vk_chain);
    copy_pad16(&mut out[40..56], game);
    copy_pad16(&mut out[56..72], inputs);
    out[72..76].copy_from_slice(&entry_count.to_le_bytes());
    out[76..80].copy_from_slice(&entry_off.to_le_bytes());
    out[80..84].copy_from_slice(&bind_count.to_le_bytes());
    out[84..88].copy_from_slice(&bind_off.to_le_bytes());
    out[88..92].copy_from_slice(&mod_count.to_le_bytes());
    out[92..96].copy_from_slice(&mod_off_val.to_le_bytes());
    out[96..104].copy_from_slice(&blob_off.to_le_bytes());
    out[104..112].copy_from_slice(&blob_size.to_le_bytes());
    out[112..114].copy_from_slice(&subgroup_size.to_le_bytes());
    out[114..116].copy_from_slice(&ssbo_align.to_le_bytes());
    let ab = abi.as_bytes();
    let an = ab.len().min(12);
    out[116..116 + an].copy_from_slice(&ab[..an]);
    out
}

/// Pack a 64-byte `dmsh_vk_entry` (`vk_android_delta.py::ENTRY.pack`).
#[allow(clippy::too_many_arguments)]
pub fn pack_entry(
    key: u64,
    vin_types: u64,
    stage: u8,
    mod_count: u8,
    flags: u16,
    m0: u32,
    b0: u32,
    bind_count: u16,
    fout_types: u16,
    local: [u16; 3],
    fout_mask: u8,
    uint_mask: u8,
    shared: u32,
    c1_off_lo: u32,
    c1_len: u32,
    vin_mask: u32,
) -> [u8; 64] {
    let mut out = [0u8; 64];
    out[0..8].copy_from_slice(&key.to_le_bytes());
    out[8..16].copy_from_slice(&vin_types.to_le_bytes());
    out[16] = stage;
    out[17] = mod_count;
    out[18..20].copy_from_slice(&flags.to_le_bytes());
    out[20..24].copy_from_slice(&m0.to_le_bytes());
    out[24..28].copy_from_slice(&b0.to_le_bytes());
    out[28..30].copy_from_slice(&bind_count.to_le_bytes());
    out[30..32].copy_from_slice(&fout_types.to_le_bytes());
    out[32..34].copy_from_slice(&local[0].to_le_bytes());
    out[34..36].copy_from_slice(&local[1].to_le_bytes());
    out[36..38].copy_from_slice(&local[2].to_le_bytes());
    out[38] = fout_mask;
    out[39] = uint_mask;
    out[40..44].copy_from_slice(&shared.to_le_bytes());
    out[44..48].copy_from_slice(&c1_off_lo.to_le_bytes());
    out[48..52].copy_from_slice(&c1_len.to_le_bytes());
    out[52..56].copy_from_slice(&vin_mask.to_le_bytes());
    // 56..60 = c1_off_hi (0 initially), 60..64 = reserved (0)
    out
}

/// Pack a 16-byte `dmsh_vk_module` (`vk_android_delta.py::MOD.pack`).
pub fn pack_mod(
    off_lo: u32,
    size: u32,
    stored: u32,
    variant: u8,
    codec: u8,
    off_hi: u16,
) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&off_lo.to_le_bytes());
    out[4..8].copy_from_slice(&size.to_le_bytes());
    out[8..12].copy_from_slice(&stored.to_le_bytes());
    out[12] = variant;
    out[13] = codec;
    out[14..16].copy_from_slice(&off_hi.to_le_bytes());
    out
}

/// Pack a 24-byte `dmsh_vk_bind`.
#[allow(clippy::too_many_arguments)]
pub fn pack_bind(
    kind: u8,
    desc: u8,
    binding: u16,
    set: u8,
    flags: u8,
    count: u16,
    reg: i16,
    off: u16,
    skind: u8,
    dim: u8,
    sreg: i16,
    soff: u16,
    bytes: u32,
) -> [u8; 24] {
    let mut out = [0u8; 24];
    out[0] = kind;
    out[1] = desc;
    out[2..4].copy_from_slice(&binding.to_le_bytes());
    out[4] = set;
    out[5] = flags;
    out[6..8].copy_from_slice(&count.to_le_bytes());
    out[8..10].copy_from_slice(&reg.to_le_bytes());
    out[10..12].copy_from_slice(&off.to_le_bytes());
    out[12] = skind;
    out[13] = dim;
    out[14..16].copy_from_slice(&sreg.to_le_bytes());
    out[16..18].copy_from_slice(&soff.to_le_bytes());
    // 18..20 reserved = 0
    out[20..24].copy_from_slice(&bytes.to_le_bytes());
    out
}

/// Compute `DMSH_VK_ABI` (12 hex chars, `vk_android_delta.py::abi_digest`).
pub fn abi_digest(paths: &[&Path]) -> Result<String> {
    let block_re = block_comment_re().ok_or_else(|| {
        PolarError::InvalidInput("internal error compiling block comment regex".to_owned())
    })?;
    let line_re = line_comment_re().ok_or_else(|| {
        PolarError::InvalidInput("internal error compiling line comment regex".to_owned())
    })?;
    let mut h = Sha256::new();
    h.update(b"dmsh_vk_abi\0");
    for p in paths {
        let raw = fs::read_to_string(p)
            .map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
        let no_block = block_re.replace_all(&raw, " ");
        let no_line = line_re.replace_all(&no_block, "");
        let collapsed: String = no_line.split_whitespace().collect::<Vec<_>>().join(" ");
        let basename = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        h.update(basename.as_bytes());
        h.update(b"\0");
        h.update(collapsed.as_bytes());
        h.update(b"\0");
    }
    let digest = h.finalize();
    Ok(hex_lower(&digest[..6]))
}

fn block_comment_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)/\*.*?\*/").ok())
        .as_ref()
}

fn line_comment_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"//[^\n]*").ok()).as_ref()
}

/// Zero the file-position fields of a 64-byte entry (`vk_android_delta.py::zeroed`).
pub fn zeroed_entry(entry: &[u8]) -> [u8; 64] {
    let mut e = [0u8; 64];
    let n = entry.len().min(64);
    e[..n].copy_from_slice(&entry[..n]);
    for o in ENTRY_POS_OFFSETS {
        e[o..o + 4].fill(0);
    }
    e
}

/// Compute the 16-hex manifest hash of one shader library entry (`vk_android_delta.py::entry_hash`).
pub fn entry_hash(entry: &[u8], binds: &[u8], c1: &[u8], modules: &[(u8, &[u8])]) -> String {
    let mut h = Sha256::new();
    h.update(b"DMVKENT1");
    h.update(zeroed_entry(entry));
    h.update((binds.len() as u32).to_le_bytes());
    h.update(binds);
    h.update((c1.len() as u32).to_le_bytes());
    h.update(c1);
    for &(variant, spirv) in modules {
        h.update(u32::from(variant).to_le_bytes());
        h.update((spirv.len() as u32).to_le_bytes());
        h.update(spirv);
    }
    let digest = h.finalize();
    hex_lower(&digest[..HASH_LEN / 2])
}

/// Decompress stored module bytes according to `codec` (`vk_android_delta.py::spirv`).
pub fn decompress_spirv(stored: &[u8], codec: u8, vk: &VkAbi) -> Result<Vec<u8>> {
    if codec == vk.codec_zstd {
        zstd::stream::decode_all(stored).map_err(|e| PolarError::InvalidInput(format!("zstd: {e}")))
    } else if codec == vk.codec_raw {
        Ok(stored.to_vec())
    } else {
        Err(PolarError::InvalidInput(format!("codec {codec}")))
    }
}

/// One module record read from a `dmsh_vk.lib`.
#[derive(Debug, Clone)]
pub struct LibMod {
    pub variant: u8,
    pub size: u32,
    pub stored: Vec<u8>,
    pub codec: u8,
}

/// One shader entry read from a `dmsh_vk.lib`.
#[derive(Debug, Clone)]
pub struct LibEntry {
    pub key: String,
    pub entry: [u8; 64],
    pub binds: Vec<u8>,
    pub c1: Vec<u8>,
    pub mods: Vec<LibMod>,
}

/// Read-only `dmsh_vk.lib` reader backed by `FileExt::read_exact_at` (`pread`).
///
/// Safe for multi-GB libraries on 8 GB RAM devices without holding the blob in RAM.
#[derive(Debug)]
pub struct VkLibrary {
    pub path: PathBuf,
    file: File,
    pub size: u64,
    pub chain: String,
    pub version: String,
    pub game: String,
    pub inputs: String,
    pub abi: String,
    pub ne: usize,
    pub eo: u64,
    pub nb: usize,
    pub bo: u64,
    pub nm: usize,
    pub mo: u64,
    pub blob_off: u64,
    pub blob_size: u64,
    pub sg: u16,
    pub sa: u16,
    pub index: HashMap<String, usize>,
    bind_size: usize,
}

impl VkLibrary {
    pub fn open(path: impl AsRef<Path>, vk: &VkAbi) -> Result<Self> {
        let p = path.as_ref().to_path_buf();
        let file =
            File::open(&p).map_err(|e| PolarError::io(format!("opening {}", p.display()), e))?;
        let size = file
            .metadata()
            .map_err(|e| PolarError::io(format!("stating {}", p.display()), e))?
            .len();
        if size < vk.header_size as u64 {
            return Err(PolarError::InvalidInput(format!(
                "{}: shorter than the header",
                p.display()
            )));
        }
        let mut head = [0u8; 128];
        file.read_exact_at(&mut head, 0)
            .map_err(|e| PolarError::io(format!("reading header of {}", p.display()), e))?;

        let magic = le_u32(&head, 0);
        let version = le_u32(&head, 4);
        if magic != vk.lib_magic || version != vk.lib_version {
            return Err(PolarError::InvalidInput(format!(
                "{}: magic {magic:#x} version {version}, not a library this tool reads",
                p.display()
            )));
        }
        let ne = le_u32(&head, 72) as usize;
        let eo = u64::from(le_u32(&head, 76));
        let nb = le_u32(&head, 80) as usize;
        let bo = u64::from(le_u32(&head, 84));
        let nm = le_u32(&head, 88) as usize;
        let mo = u64::from(le_u32(&head, 92));
        let blob_off = le_u64(&head, 96);
        let blob_size = le_u64(&head, 104);
        let sg = le_u16(&head, 112);
        let sa = le_u16(&head, 114);

        let entries_end = eo.saturating_add((ne as u64).saturating_mul(vk.entry_size as u64));
        let binds_end = bo.saturating_add((nb as u64).saturating_mul(vk.bind_size as u64));
        let mods_end = mo.saturating_add((nm as u64).saturating_mul(vk.mod_size as u64));
        let blob_end = blob_off.saturating_add(blob_size);
        if entries_end > size || binds_end > size || mods_end > size || blob_end > size {
            return Err(PolarError::InvalidInput(format!(
                "{}: a table out of the file",
                p.display()
            )));
        }

        let chain = trim_nul_ascii(&head[8..24]);
        let vkc = trim_nul_ascii(&head[24..40]);
        let game = trim_nul_ascii(&head[40..56]);
        let inputs = trim_nul_ascii(&head[56..72]);
        let abi_raw = &head[116..128];
        let abi_valid = abi_raw.iter().any(|&c| c != 0)
            && abi_raw
                .iter()
                .all(|&c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        let abi = if abi_valid {
            trim_nul_ascii(abi_raw)
        } else {
            String::new()
        };

        // Read entry table once to index keys.
        let mut entry_table = vec![0u8; ne * vk.entry_size];
        if !entry_table.is_empty() {
            file.read_exact_at(&mut entry_table, eo)
                .map_err(|e| PolarError::io(format!("reading entries of {}", p.display()), e))?;
        }
        let mut index = HashMap::with_capacity(ne);
        for i in 0..ne {
            let k = le_u64(&entry_table, i * vk.entry_size);
            index.insert(format!("{k:016x}"), i);
        }

        Ok(Self {
            path: p,
            file,
            size,
            chain,
            version: vkc,
            game,
            inputs,
            abi,
            ne,
            eo,
            nb,
            bo,
            nm,
            mo,
            blob_off,
            blob_size,
            sg,
            sa,
            index,
            bind_size: vk.bind_size,
        })
    }

    pub fn read_entry_raw(&self, i: usize) -> Result<[u8; 64]> {
        if i >= self.ne {
            return Err(PolarError::InvalidInput(format!(
                "{}: entry index {i} out of range",
                self.path.display()
            )));
        }
        let mut e = [0u8; 64];
        self.file
            .read_exact_at(&mut e, self.eo + (i as u64) * 64)
            .map_err(|err| {
                PolarError::io(format!("reading entry {i} of {}", self.path.display()), err)
            })?;
        Ok(e)
    }

    pub fn read_mod_raw(&self, j: usize) -> Result<[u8; 16]> {
        if j >= self.nm {
            return Err(PolarError::InvalidInput(format!(
                "{}: module index {j} out of range",
                self.path.display()
            )));
        }
        let mut m = [0u8; 16];
        self.file
            .read_exact_at(&mut m, self.mo + (j as u64) * 16)
            .map_err(|err| {
                PolarError::io(
                    format!("reading module {j} of {}", self.path.display()),
                    err,
                )
            })?;
        Ok(m)
    }

    pub fn entry(&self, i: usize) -> Result<LibEntry> {
        if i >= self.ne {
            return Err(PolarError::InvalidInput(format!(
                "{}: entry index {i} out of range",
                self.path.display()
            )));
        }
        let mut e = [0u8; 64];
        self.file
            .read_exact_at(&mut e, self.eo + (i as u64) * 64)
            .map_err(|err| {
                PolarError::io(format!("reading entry {i} of {}", self.path.display()), err)
            })?;
        let key_u = le_u64(&e, 0);
        let key = format!("{key_u:016x}");
        let mc = usize::from(e[17]);
        let m0 = le_u32(&e, 20) as usize;
        let b0 = le_u32(&e, 24) as usize;
        let bc = usize::from(le_u16(&e, 28));
        let c1o = c1_off(&e);
        let c1_len = u64::from(le_u32(&e, 48));
        if m0.saturating_add(mc) > self.nm
            || b0.saturating_add(bc) > self.nb
            || c1o
                .checked_add(c1_len)
                .is_none_or(|end| end > self.blob_size)
        {
            return Err(PolarError::InvalidInput(format!(
                "{}: entry {key} out of range",
                self.path.display()
            )));
        }

        let mut binds = vec![0u8; bc * self.bind_size];
        if !binds.is_empty() {
            self.file
                .read_exact_at(&mut binds, self.bo + (b0 * self.bind_size) as u64)
                .map_err(|err| {
                    PolarError::io(
                        format!("reading binds of {key} in {}", self.path.display()),
                        err,
                    )
                })?;
        }
        let mut c1 = vec![0u8; c1_len as usize];
        if !c1.is_empty() {
            self.file
                .read_exact_at(&mut c1, self.blob_off + c1o)
                .map_err(|err| {
                    PolarError::io(
                        format!("reading c1 of {key} in {}", self.path.display()),
                        err,
                    )
                })?;
        }

        let mut mod_table = vec![0u8; mc * 16];
        if !mod_table.is_empty() {
            self.file
                .read_exact_at(&mut mod_table, self.mo + (m0 as u64) * 16)
                .map_err(|err| {
                    PolarError::io(
                        format!("reading mod recs of {key} in {}", self.path.display()),
                        err,
                    )
                })?;
        }
        let mut mods = Vec::with_capacity(mc);
        for j in 0..mc {
            let rec = &mod_table[j * 16..(j + 1) * 16];
            let off_lo = le_u32(rec, 0);
            let size = le_u32(rec, 4);
            let stored_len = le_u32(rec, 8);
            let variant = rec[12];
            let codec = rec[13];
            let off_hi = le_u16(rec, 14);
            let off = mod_off(off_lo, off_hi);
            if off
                .checked_add(u64::from(stored_len))
                .is_none_or(|end| end > self.blob_size)
            {
                return Err(PolarError::InvalidInput(format!(
                    "{}: entry {key}: a module out of the blob",
                    self.path.display()
                )));
            }
            let mut stored = vec![0u8; stored_len as usize];
            if !stored.is_empty() {
                self.file
                    .read_exact_at(&mut stored, self.blob_off + off)
                    .map_err(|err| {
                        PolarError::io(
                            format!("reading mod {variant} of {key} in {}", self.path.display()),
                            err,
                        )
                    })?;
            }
            mods.push(LibMod {
                variant,
                size,
                stored,
                codec,
            });
        }
        Ok(LibEntry {
            key,
            entry: e,
            binds,
            c1,
            mods,
        })
    }

    pub fn hash_of(&self, i: usize, vk: &VkAbi) -> Result<(String, String, LibEntry)> {
        let ent = self.entry(i)?;
        let mut decompressed: Vec<(u8, Vec<u8>)> = Vec::with_capacity(ent.mods.len());
        for m in &ent.mods {
            let sp = decompress_spirv(&m.stored, m.codec, vk)?;
            if sp.len() != m.size as usize {
                return Err(PolarError::InvalidInput(format!(
                    "{}: entry {}: module {} is {} bytes, its record says {}",
                    self.path.display(),
                    ent.key,
                    m.variant,
                    sp.len(),
                    m.size
                )));
            }
            decompressed.push((m.variant, sp));
        }
        let slices: Vec<(u8, &[u8])> = decompressed
            .iter()
            .map(|(v, b)| (*v, b.as_slice()))
            .collect();
        let h = entry_hash(&ent.entry, &ent.binds, &ent.c1, &slices);
        let k = ent.key.clone();
        Ok((k, h, ent))
    }

    /// Sequentially verify all entry records and module records in `dmsh_vk.lib` without
    /// random `pread`s or zstd decompression of the SPIR-V blob.
    ///
    /// Checks:
    /// - Strictly increasing 64-bit keys across the entry table
    /// - Every entry's `m0 + mc <= nm`, `b0 + bc <= nb`, and `c1_off + c1_len <= blob_size`
    /// - Every module record's codec (`codec_zstd` or `codec_raw`) and `off + stored_len <= blob_size`
    pub fn verify_structure(&self, vk: &VkAbi) -> Result<()> {
        let mut entry_table = vec![0u8; self.ne * vk.entry_size];
        if !entry_table.is_empty() {
            self.file
                .read_exact_at(&mut entry_table, self.eo)
                .map_err(|err| {
                    PolarError::io(format!("reading entries of {}", self.path.display()), err)
                })?;
        }
        let mut prev_key: Option<u64> = None;
        for i in 0..self.ne {
            let e = &entry_table[i * vk.entry_size..(i + 1) * vk.entry_size];
            let key_u = le_u64(e, 0);
            if let Some(prev) = prev_key {
                if key_u <= prev {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: entry table not strictly sorted at index {i} ({key_u:016x} <= {prev:016x})",
                        self.path.display()
                    )));
                }
            }
            prev_key = Some(key_u);
            let mc = usize::from(e[17]);
            let m0 = le_u32(e, 20) as usize;
            let b0 = le_u32(e, 24) as usize;
            let bc = usize::from(le_u16(e, 28));
            let c1o = c1_off(e);
            let c1_len = u64::from(le_u32(e, 48));
            if m0.saturating_add(mc) > self.nm
                || b0.saturating_add(bc) > self.nb
                || c1o
                    .checked_add(c1_len)
                    .is_none_or(|end| end > self.blob_size)
            {
                return Err(PolarError::InvalidInput(format!(
                    "{}: entry {key_u:016x} out of range",
                    self.path.display()
                )));
            }
        }

        let mut mod_table = vec![0u8; self.nm * vk.mod_size];
        if !mod_table.is_empty() {
            self.file
                .read_exact_at(&mut mod_table, self.mo)
                .map_err(|err| {
                    PolarError::io(format!("reading mod table of {}", self.path.display()), err)
                })?;
        }
        for j in 0..self.nm {
            let rec = &mod_table[j * vk.mod_size..(j + 1) * vk.mod_size];
            let off_lo = le_u32(rec, 0);
            let stored_len = le_u32(rec, 8);
            let codec = rec[13];
            let off_hi = le_u16(rec, 14);
            if codec != vk.codec_zstd && codec != vk.codec_raw {
                return Err(PolarError::InvalidInput(format!(
                    "{}: module {j}: unsupported codec {codec}",
                    self.path.display()
                )));
            }
            let off = mod_off(off_lo, off_hi);
            if off
                .checked_add(u64::from(stored_len))
                .is_none_or(|end| end > self.blob_size)
            {
                return Err(PolarError::InvalidInput(format!(
                    "{}: module {j} out of the blob",
                    self.path.display()
                )));
            }
        }
        Ok(())
    }
}

/// Open and structurally verify a written `dmsh_vk.lib` in two sequential table reads
/// (header, sorted keys, entry ranges, module codecs and blob extents).
pub fn verify_library_structure(path: impl AsRef<Path>, vk: &VkAbi) -> Result<VkLibrary> {
    let lib = VkLibrary::open(path, vk)?;
    lib.verify_structure(vk)?;
    Ok(lib)
}

/// Hash a specific subset of keys in an already-open library in parallel (used as fallback
/// when resuming legacy `.r` result files that lack a precomputed `entry_hash`).
pub fn library_hashes_for_keys(
    lib: &VkLibrary,
    keys: &[String],
    vk: &VkAbi,
    nj: usize,
) -> Result<BTreeMap<String, String>> {
    if keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    let indices: Vec<usize> = keys
        .iter()
        .filter_map(|k| lib.index.get(k).copied())
        .collect();
    if indices.is_empty() {
        return Ok(BTreeMap::new());
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(nj.max(1))
        .build()
        .map_err(|e| PolarError::InvalidInput(format!("creating hash thread pool: {e}")))?;
    let pairs: Result<Vec<(String, String)>> = pool.install(|| {
        indices
            .into_par_iter()
            .map(|i| lib.hash_of(i, vk).map(|(k, h, _)| (k, h)))
            .collect()
    });
    let mut out = BTreeMap::new();
    for (k, h) in pairs? {
        out.insert(k, h);
    }
    Ok(out)
}

/// Hash every entry in a library file in parallel (`vk_android_delta.py::library_hashes`).
pub fn library_hashes(
    path: impl AsRef<Path>,
    vk: &VkAbi,
    nj: usize,
) -> Result<(VkLibrary, BTreeMap<String, String>)> {
    let lib = VkLibrary::open(path, vk)?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(nj.max(1))
        .build()
        .map_err(|e| PolarError::InvalidInput(format!("creating hash thread pool: {e}")))?;
    let pairs: Result<Vec<(String, String)>> = pool.install(|| {
        (0..lib.ne)
            .into_par_iter()
            .map(|i| lib.hash_of(i, vk).map(|(k, h, _)| (k, h)))
            .collect()
    });
    let mut out = BTreeMap::new();
    for (k, h) in pairs? {
        out.insert(k, h);
    }
    Ok((lib, out))
}

/// Check whether two library files differ only inside `STAMP_FIELDS`
/// (`vk_android_delta.py::stamp_only`).
pub fn stamp_only(old: &Path, new: &Path) -> Result<bool> {
    let sz_old = fs::metadata(old)
        .map_err(|e| PolarError::io(format!("stating {}", old.display()), e))?
        .len();
    let sz_new = fs::metadata(new)
        .map_err(|e| PolarError::io(format!("stating {}", new.display()), e))?
        .len();
    if sz_old != sz_new {
        return Ok(false);
    }
    let mut a =
        File::open(old).map_err(|e| PolarError::io(format!("opening {}", old.display()), e))?;
    let mut b =
        File::open(new).map_err(|e| PolarError::io(format!("opening {}", new.display()), e))?;
    let mut ha = vec![0u8; 128.min(sz_old as usize)];
    let mut hb = vec![0u8; ha.len()];
    a.read_exact(&mut ha)
        .map_err(|e| PolarError::io(format!("reading {}", old.display()), e))?;
    b.read_exact(&mut hb)
        .map_err(|e| PolarError::io(format!("reading {}", new.display()), e))?;
    for (off, n) in STAMP_FIELDS {
        if off + n <= ha.len() {
            ha[off..off + n].fill(0);
            hb[off..off + n].fill(0);
        }
    }
    if ha != hb {
        return Ok(false);
    }
    const CHUNK: usize = 1 << 20;
    let mut ba = vec![0u8; CHUNK];
    let mut bb = vec![0u8; CHUNK];
    loop {
        let na = a
            .read(&mut ba)
            .map_err(|e| PolarError::io(format!("reading {}", old.display()), e))?;
        let nb = b
            .read(&mut bb)
            .map_err(|e| PolarError::io(format!("reading {}", new.display()), e))?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

/// Rewrite the `version` and `abi` fields of the first 128 bytes of a library header
/// (`vk_android_delta.py::restamped_header`).
pub fn restamped_header(head: &[u8], version: &str, abi: &str) -> Vec<u8> {
    let mut h = head[..head.len().min(128)].to_vec();
    if h.len() < 128 {
        h.resize(128, 0);
    }
    let (vo, vn) = STAMP_FIELDS[0];
    h[vo..vo + vn].fill(0);
    let vb = version.as_bytes();
    let vlen = vb.len().min(vn);
    h[vo..vo + vlen].copy_from_slice(&vb[..vlen]);

    let (ao, an) = STAMP_FIELDS[1];
    h[ao..ao + an].fill(0);
    let ab = abi.as_bytes();
    let alen = ab.len().min(an);
    h[ao..ao + alen].copy_from_slice(&ab[..alen]);
    h
}

/// Streaming SHA-256 hex digest of a file (`vk_android_delta.py::sha256_file`).
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f =
        File::open(path).map_err(|e| PolarError::io(format!("opening {}", path.display()), e))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| PolarError::io(format!("reading {}", path.display()), e))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex_lower(&h.finalize()))
}

/// Parsed `vk_delta.tsv` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub game: String,
    pub inputs: String,
    pub from: BTreeMap<String, usize>,
    pub stamp: BTreeMap<String, (String, String)>,
    pub hashes: BTreeMap<String, String>,
}

fn is_lower_hex_len(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_upper_hex_len(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

fn is_key_row(line: &str) -> bool {
    let Some((k, h)) = line.split_once('\t') else {
        return false;
    };
    !h.contains('\t') && is_lower_hex_len(k, 16) && (h == "-" || is_lower_hex_len(h, HASH_LEN))
}

fn is_from_row(line: &str) -> bool {
    let mut it = line.split('\t');
    let (Some("from"), Some(v), Some(n), None) = (it.next(), it.next(), it.next(), it.next())
    else {
        return false;
    };
    is_lower_hex_len(v, 12) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
}

fn is_stamp_row(line: &str) -> bool {
    let mut it = line.split('\t');
    let (Some("stamp"), Some(v), Some(o), Some(n), None) =
        (it.next(), it.next(), it.next(), it.next(), it.next())
    else {
        return false;
    };
    is_lower_hex_len(v, 12) && is_lower_hex_len(o, 64) && is_lower_hex_len(n, 64)
}

/// Leak and format validation of a `vk_delta.tsv` text (`vk_android_delta.py::manifest_problems`).
pub fn manifest_problems(text: &str) -> Vec<String> {
    let mut bad = Vec::new();
    let mut seen = BTreeSet::new();
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let head: Vec<&str> = MANIFEST_HEAD_TEXT
        .trim_end_matches('\n')
        .split('\n')
        .collect();
    if lines.len() < head.len() || lines[..head.len()] != head[..] {
        bad.push("the comment at the top is not the one format_manifest writes".to_owned());
    }
    let start = head.len().min(lines.len());
    for (idx, &l) in lines[start..].iter().enumerate() {
        let n = start + idx + 1;
        let c: Vec<&str> = l.split('\t').collect();
        match c.first().copied().unwrap_or("") {
            row @ ("version" | "game" | "inputs") => {
                let valid = c.len() == 2
                    && match row {
                        "version" | "inputs" => is_lower_hex_len(c[1], 12),
                        "game" => is_upper_hex_len(c[1], 16),
                        _ => false,
                    };
                if !valid {
                    bad.push(format!(
                        "line {n}: a {row} row that is not one value of its form"
                    ));
                } else if seen.contains(row) {
                    bad.push(format!("line {n}: {row} twice"));
                }
                seen.insert(row);
            }
            _ => {
                if !(is_key_row(l) || is_from_row(l) || is_stamp_row(l)) {
                    bad.push(format!(
                        "line {n}: not a key and a hash ({} characters)",
                        l.chars().count()
                    ));
                }
            }
        }
    }
    for r in ["version", "game", "inputs"] {
        if !seen.contains(r) {
            bad.push(format!("no {r} row"));
        }
    }
    bad
}

/// Format a `vk_delta.tsv` manifest and verify it passes `manifest_problems`
/// (`vk_android_delta.py::format_manifest`).
pub fn format_manifest(
    version: &str,
    game: &str,
    inputs: &str,
    hashes: &BTreeMap<String, String>,
    froms: &[(String, usize)],
    stamps: &[(String, String, String)],
) -> Result<String> {
    let mut from_sorted: Vec<&(String, usize)> = froms.iter().collect();
    from_sorted.sort();
    let mut stamp_sorted: Vec<&(String, String, String)> = stamps.iter().collect();
    stamp_sorted.sort();

    let mut text = String::with_capacity(MANIFEST_HEAD_TEXT.len() + hashes.len() * 36);
    text.push_str(MANIFEST_HEAD_TEXT);
    text.push_str(&format!("version\t{version}\n"));
    text.push_str(&format!("game\t{game}\n"));
    text.push_str(&format!("inputs\t{inputs}\n"));
    for (v, n) in from_sorted {
        text.push_str(&format!("from\t{v}\t{n}\n"));
    }
    for (v, o, n) in stamp_sorted {
        text.push_str(&format!("stamp\t{v}\t{o}\t{n}\n"));
    }
    for (k, h) in hashes {
        text.push_str(&format!("{k}\t{h}\n"));
    }
    let bad = manifest_problems(&text);
    if !bad.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "manifest: {}",
            bad.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
        )));
    }
    Ok(text)
}

/// Parse and validate a `vk_delta.tsv` manifest (`vk_android_delta.py::parse_manifest`).
pub fn parse_manifest(text: &str) -> Result<Manifest> {
    let bad = manifest_problems(text);
    if !bad.is_empty() {
        return Err(PolarError::InvalidInput(
            bad.iter().take(3).cloned().collect::<Vec<_>>().join("; "),
        ));
    }
    let mut version = String::new();
    let mut game = String::new();
    let mut inputs = String::new();
    let mut from = BTreeMap::new();
    let mut stamp = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    for l in text.split('\n') {
        let c: Vec<&str> = l.split('\t').collect();
        match c.first().copied().unwrap_or("") {
            "version" if c.len() == 2 => version = c[1].to_owned(),
            "game" if c.len() == 2 => game = c[1].to_owned(),
            "inputs" if c.len() == 2 => inputs = c[1].to_owned(),
            "from" if c.len() == 3 => {
                if let Ok(n) = c[2].parse::<usize>() {
                    from.insert(c[1].to_owned(), n);
                }
            }
            "stamp" if c.len() == 4 => {
                stamp.insert(c[1].to_owned(), (c[2].to_owned(), c[3].to_owned()));
            }
            _ if c.len() == 2 && is_key_row(l) => {
                hashes.insert(c[0].to_owned(), c[1].to_owned());
            }
            _ => {}
        }
    }
    Ok(Manifest {
        version,
        game,
        inputs,
        from,
        stamp,
        hashes,
    })
}

/// Keys of `shader_seen.tsv` that exist in `map_keys`, sorted and deduplicated
/// (`vk_android_delta.py::selection`).
pub fn selection(seen_text: &str, map_keys: &BTreeSet<String>) -> Vec<String> {
    let mut out = BTreeSet::new();
    for l in seen_text.split('\n') {
        if let Some(prefix) = l.get(..16) {
            if is_lower_hex_len(prefix, 16) && map_keys.contains(prefix) {
                out.insert(prefix.to_owned());
            }
        }
    }
    out.into_iter().collect()
}

/// Keys a phone's shaders step builds (`vk_android_delta.py::phone_keys`).
pub fn phone_keys(
    map_keys: &BTreeSet<String>,
    seen_text: Option<&str>,
    pairs: &BTreeMap<String, BTreeSet<String>>,
) -> Result<BTreeSet<String>> {
    let Some(seen) = seen_text else {
        return Ok(map_keys.clone());
    };
    let sel = selection(seen, map_keys);
    if sel.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "the profile's {SELECTED_FILE} names none of the shaders of its shader_map.tsv"
        )));
    }
    let want: BTreeSet<String> = sel.into_iter().collect();
    Ok(build_keys(&want, map_keys, pairs).into_iter().collect())
}

/// `(in_manifest, out_of_manifest)` in `keys`'s order (`vk_android_delta.py::coverage`).
pub fn coverage(manifest: Option<&Manifest>, keys: &[String]) -> (Vec<String>, Vec<String>) {
    let mut inm = Vec::new();
    let mut outm = Vec::new();
    match manifest {
        Some(m) => {
            for k in keys {
                if m.hashes.contains_key(k) {
                    inm.push(k.clone());
                } else {
                    outm.push(k.clone());
                }
            }
        }
        None => {
            outm.extend(keys.iter().cloned());
        }
    }
    (inm, outm)
}

/// Keys eligible for delta reuse (`vk_android_delta.py::reuse_candidates`).
pub fn reuse_candidates(
    manifest: Option<&Manifest>,
    keys: &[String],
    done: &BTreeSet<String>,
) -> Vec<String> {
    let Some(m) = manifest else {
        return Vec::new();
    };
    keys.iter()
        .filter(|k| !done.contains(*k) && m.hashes.get(*k).is_some_and(|h| h != "-"))
        .cloned()
        .collect()
}

/// Find the newest older library holding `key` with the manifest's exact hash
/// (`vk_android_delta.py::find_entry`).
pub fn find_entry<'a>(
    manifest: &Manifest,
    key: &str,
    libs: &'a [VkLibrary],
    vk: &VkAbi,
) -> (Option<&'a VkLibrary>, Option<LibEntry>, Vec<String>) {
    let mut errs = Vec::new();
    let want_hash = manifest.hashes.get(key).map(String::as_str);
    for lib in libs {
        let Some(&i) = lib.index.get(key) else {
            continue;
        };
        match lib.hash_of(i, vk) {
            Ok((_, h, ent)) => {
                if Some(h.as_str()) == want_hash {
                    return (Some(lib), Some(ent), errs);
                }
            }
            Err(ex) => errs.push(format!("{}: ValueError: {ex}", lib.version)),
        }
    }
    (None, None, errs)
}

/// `vk_android_delta.py::entry_as_manifest`.
pub fn entry_as_manifest(want: Option<&str>, got: Option<&str>) -> bool {
    want == got || (got.is_none() && matches!(want, None | Some("-")))
}

/// `vk_android_delta.py::check`.
#[allow(clippy::type_complexity)]
pub fn check_manifest(
    manifest: Option<&Manifest>,
    keys: &[String],
    hashes: &BTreeMap<String, String>,
) -> (
    Vec<String>,
    Vec<String>,
    Vec<(String, String, Option<String>)>,
) {
    let (inm, outm) = coverage(manifest, keys);
    let mut diff = Vec::new();
    if let Some(m) = manifest {
        for k in &inm {
            let want = m.hashes.get(k).map(String::as_str);
            let got = hashes.get(k).map(String::as_str);
            if !entry_as_manifest(want, got) {
                diff.push((
                    k.clone(),
                    want.unwrap_or("").to_owned(),
                    got.map(str::to_owned),
                ));
            }
        }
    }
    (inm, outm, diff)
}

/// `vk_android_delta.py::to_translate`.
pub fn to_translate(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> Vec<String> {
    new.iter()
        .filter(|(k, h)| h.as_str() == "-" || old.get(*k) != Some(*h))
        .map(|(k, _)| k.clone())
        .collect()
}

/// `vk_android_delta.py::not_built_there`.
pub fn not_built_there(manifest: Option<&Manifest>, keys: &[String]) -> BTreeSet<String> {
    let Some(m) = manifest else {
        return BTreeSet::new();
    };
    keys.iter()
        .filter(|k| m.hashes.get(*k).map(String::as_str) == Some("-"))
        .cloned()
        .collect()
}
