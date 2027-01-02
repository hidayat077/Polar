//! Exact Rust port of the 11 `BORROWED` functions from `dm/gfx/tools/dmsh_build.py`
//! plus `record_key` and `locate` from `dm/gfx/tools/vk_android_build.py`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use memchr::memmem;
use polar_core::{game::Game, EnvOverlay, LogSink, PolarError, Result};
use polar_shader_split::key::{skey, KeySkip};
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::abi::DmshAbi;
use crate::ampere;

const REC_SEP: &[u8; 8] = b"BTCDBTCD";
const CTL_MAGIC_BYTES: [u8; 4] = [0x34, 0x12, 0x76, 0x98];
const GFX_MAGIC_BYTES: [u8; 4] = [0x78, 0x56, 0x34, 0x12];
const CS_MAGIC_BYTES: [u8; 4] = [0x79, 0x56, 0x34, 0x12];

#[inline]
fn le_u16(d: &[u8], off: usize) -> Option<u16> {
    let s = d.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn le_u32(d: &[u8], off: usize) -> Option<u32> {
    let s = d.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn le_u64(d: &[u8], off: usize) -> Option<u64> {
    let s = d.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

/// An indexed `.bin` shader package file (`File` + record boundary offsets, ending at file size).
///
/// Records are read on demand via `FileExt::read_exact_at` (`pread`) so multi-GB packages
/// are never held in process memory.
#[derive(Debug)]
pub struct PackFile {
    pub path: PathBuf,
    file: File,
    pub offsets: Vec<u64>,
}

impl PackFile {
    /// Open `path` and scan all `BTCDBTCD` record offsets in streaming 1 MiB chunks
    /// (matches `dmsh_build.py::record_index`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let p = path.as_ref().to_path_buf();
        let mut file =
            File::open(&p).map_err(|e| PolarError::io(format!("opening {}", p.display()), e))?;
        let file_len = file
            .metadata()
            .map_err(|e| PolarError::io(format!("stating {}", p.display()), e))?
            .len();
        if file_len == 0 {
            return Ok(Self {
                path: p,
                file,
                offsets: vec![0],
            });
        }

        // Stream scan in 1 MiB chunks with 7-byte overlap to match `re.finditer(b'BTCDBTCD', m)`
        // (non-overlapping matches in order) without mapping gigabytes of address space.
        const CHUNK: usize = 1 << 20;
        const OVERLAP: usize = REC_SEP.len() - 1;
        let finder = memmem::Finder::new(REC_SEP);
        let mut buf = vec![0u8; CHUNK + OVERLAP];
        let mut valid_prefix = 0usize;
        let mut chunk_base: u64 = 0;
        let mut min_next_pos: u64 = 0;
        let mut offsets = Vec::new();

        loop {
            let n = file
                .read(&mut buf[valid_prefix..valid_prefix + CHUNK])
                .map_err(|e| PolarError::io(format!("scanning {}", p.display()), e))?;
            if n == 0 {
                break;
            }
            let total = valid_prefix + n;
            let mut pos = 0usize;
            while let Some(rel) = finder.find(&buf[pos..total]) {
                let hit = pos + rel;
                let abs = chunk_base + hit as u64;
                if abs >= min_next_pos {
                    offsets.push(abs);
                    min_next_pos = abs + REC_SEP.len() as u64;
                    pos = hit + REC_SEP.len();
                } else {
                    pos = hit + 1;
                }
            }
            if total > OVERLAP {
                let keep_start = total - OVERLAP;
                buf.copy_within(keep_start..total, 0);
                chunk_base += keep_start as u64;
                valid_prefix = OVERLAP;
            } else {
                valid_prefix = total;
            }
        }
        offsets.push(file_len);
        Ok(Self {
            path: p,
            file,
            offsets,
        })
    }

    pub fn record_count(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    /// Read record `index` via `pread` (`FileExt::read_exact_at`).
    pub fn read_record(&self, index: usize) -> Result<Vec<u8>> {
        let start = *self.offsets.get(index).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{}: record index {index} out of range ({})",
                self.path.display(),
                self.record_count()
            ))
        })?;
        let end = *self.offsets.get(index + 1).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{}: record index {index} missing end offset",
                self.path.display()
            ))
        })?;
        let len = usize::try_from(end.saturating_sub(start)).map_err(|_| {
            PolarError::InvalidInput(format!(
                "{}: record {index} length overflow",
                self.path.display()
            ))
        })?;
        let mut buf = vec![0u8; len];
        if len > 0 {
            self.file.read_exact_at(&mut buf, start).map_err(|e| {
                PolarError::io(
                    format!(
                        "pread {} record {index} ({len} bytes at {start})",
                        self.path.display()
                    ),
                    e,
                )
            })?;
        }
        Ok(buf)
    }
}

/// Merge VertexA + VertexB into a single vertex program (`dmsh_build.py::vertex_ab`).
///
/// Returns `Ok(Some((merged_code_with_0x30_header, c1)))`, `Ok(None)` for ordinary vertex
/// shaders, or `Err` when a type-0 shader has malformed VertexB metadata.
pub fn vertex_ab(key: &str, code: &[u8], ctl: &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    if code.len() < 0x80 || ctl.len() < 0x760 || code.get(..4) != Some(&GFX_MAGIC_BYTES) {
        return Ok(None);
    }
    let w0 = le_u32(code, 0x30).unwrap_or(0);
    if (w0 & 0x1f) != 1 || ((w0 >> 10) & 0xf) != 0 {
        return Ok(None);
    }
    let a_sph = le_u32(ctl, 0x748).unwrap_or(0) as usize;
    let a_len = le_u32(ctl, 0x74c).unwrap_or(0) as usize;
    let b_sph = le_u32(ctl, 0x754).unwrap_or(0) as usize;
    let b_len = le_u32(ctl, 0x758).unwrap_or(0) as usize;
    if a_sph == 0 && a_len == 0 && b_sph == 0 && b_len == 0 {
        return Ok(None);
    }
    let bw0 = if b_sph >= 0x80 && b_sph + 0x50 <= code.len() {
        le_u32(code, b_sph).unwrap_or(0)
    } else {
        0
    };
    let c700 = le_u32(ctl, 0x700).unwrap_or(0) as usize;
    if a_sph != 0x30
        || b_sph != c700.saturating_add(0x30)
        || (bw0 & 0x1f) != 1
        || ((bw0 >> 10) & 0xf) != 1
        || a_len < 0x50
        || b_len < 0x50
        || !(a_len - 0x50).is_multiple_of(32)
        || !(b_len - 0x50).is_multiple_of(32)
        || b_sph.saturating_add(b_len) > code.len()
        || a_sph.saturating_add(a_len) > code.len()
    {
        return Err(PolarError::InvalidInput(format!(
            "{key}: vertex shader of shader type 0 without a VertexB part in the expected place (control +0x748 {a_sph:#x} {a_len:#x} {b_sph:#x} {b_len:#x})"
        )));
    }
    let mut sa = [0u32; 20];
    let mut sb = [0u32; 20];
    for i in 0..20 {
        sa[i] = le_u32(code, a_sph + i * 4).unwrap_or(0);
        sb[i] = le_u32(code, b_sph + i * 4).unwrap_or(0);
    }
    let mut sph = [0u32; 20];
    sph[0] = sb[0] | (sa[0] & !(0xfu32 << 10));
    for i in 1..=3 {
        sph[i] = (sa[i] & 0x00ff_ffff).max(sb[i] & 0x00ff_ffff) | (sb[i] & !0x00ff_ffff);
    }
    sph[4] = sb[4];
    for i in 5..20 {
        sph[i] = sa[i] | sb[i];
    }

    let mut a = code[a_sph + 0x50..a_sph + a_len].to_vec();
    let b = &code[b_sph + 0x50..b_sph + b_len];
    let alen = a.len();
    let mut o = 0usize;
    while o + 8 <= alen {
        if !o.is_multiple_of(32) {
            let ins = le_u64(&a, o).unwrap_or(0);
            if (ins >> 52) == 0xe30 && (ins & 0x1f) == 0xf {
                let rel = ((alen - (o + 8)) as u64) & 0x00ff_ffff;
                let patched = (0xe24u64 << 52) | (rel << 20) | (ins & 0x000f_ffff);
                a[o..o + 8].copy_from_slice(&patched.to_le_bytes());
            }
        }
        o += 8;
    }

    let mut merged = Vec::with_capacity(0x30 + 80 + a.len() + b.len());
    merged.extend_from_slice(&code[..0x30]);
    for w in sph {
        merged.extend_from_slice(&w.to_le_bytes());
    }
    merged.extend_from_slice(&a);
    merged.extend_from_slice(b);
    let c1 = code[b_sph + b_len..].to_vec();
    Ok(Some((merged, c1)))
}

/// Early fragment tests check (`dmsh_build.py::early_fragment_tests`).
#[inline]
pub fn early_fragment_tests(ctl: &[u8], code: &[u8]) -> bool {
    ctl.len() > 0x718
        && ctl[0x718] != 0
        && code.len() >= 0x50
        && (le_u32(code, 19 * 4).unwrap_or(0) & 2) == 0
}

/// Decoded transform feedback layout stream (`dmsh_build.py::tf_layout`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TfLayoutStream {
    pub stride: u32,
    pub outputs: Vec<(u32, u32)>,
}

/// Decode the four transform feedback streams from an NVN1 control section
/// (`dmsh_build.py::tf_layout`).
pub fn tf_layout(
    key: &str,
    ctl: &[u8],
    log: Option<&LogSink>,
) -> Option<Vec<Option<TfLayoutStream>>> {
    if ctl.len() < 0x6ec {
        return None;
    }
    let strides = [
        le_u16(ctl, 0x6dc)?,
        le_u16(ctl, 0x6de)?,
        le_u16(ctl, 0x6e0)?,
        le_u16(ctl, 0x6e2)?,
    ];
    if strides.iter().all(|&s| s == 0) {
        return None;
    }
    let mut out = Vec::with_capacity(4);
    for (b, &stride) in strides.iter().enumerate() {
        if stride == 0 {
            out.push(None);
            continue;
        }
        let count = ctl[0x6e8 + b] as usize;
        let loc_off = 0xdc + 0x80 * b;
        let size_off = 0x4dc + 0x80 * b;
        let locs = ctl.get(loc_off..loc_off + count)?;
        let sizes = ctl.get(size_off..size_off + count)?;
        let size_sum: u32 = sizes.iter().map(|&n| u32::from(n)).sum();
        if !(1..=128).contains(&count)
            || locs.iter().any(|&x| !(0x20..0x40).contains(&x))
            || sizes.iter().any(|&n| !(1..=4).contains(&n))
            || u32::from(stride) != 4 * size_sum
        {
            if let Some(sink) = log {
                let _ = sink.emit_red(&format!(
                    "{key}: transform feedback buffer {b} has a layout of unknown form (stride {stride}, outputs {locs:?}, components {sizes:?}): no capture entry point; see tf_layout"
                ));
            }
            return None;
        }
        let outputs: Vec<(u32, u32)> = locs
            .iter()
            .zip(sizes.iter())
            .map(|(&o, &n)| (u32::from(o - 0x20), u32::from(n)))
            .collect();
        out.push(Some(TfLayoutStream {
            stride: u32::from(stride),
            outputs,
        }));
    }
    Some(out)
}

/// Serialize `tf_layout` output to JSON matching Python (`[]` for empty streams,
/// `{"stride": ..., "outputs": [[loc, count], ...]}` for active streams).
pub fn tf_layout_to_json(tf: &[Option<TfLayoutStream>]) -> Value {
    let items: Vec<Value> = tf
        .iter()
        .map(|s| match s {
            None => Value::Array(Vec::new()),
            Some(st) => {
                let outs: Vec<Value> = st
                    .outputs
                    .iter()
                    .map(|&(loc, cnt)| json!([loc, cnt]))
                    .collect();
                let mut m = Map::new();
                m.insert("stride".to_owned(), json!(st.stride));
                m.insert("outputs".to_owned(), Value::Array(outs));
                Value::Object(m)
            }
        })
        .collect();
    Value::Array(items)
}

/// Parse `tf_layout` JSON back into `polar_spv::TfStream` slice for `spv::tf_capture`.
pub fn tf_json_to_spv_streams(val: &Value) -> Vec<Option<polar_spv::TfStream>> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .map(|item| {
            let obj = item.as_object()?;
            let stride = obj.get("stride")?.as_u64()? as u32;
            let outs = obj
                .get("outputs")?
                .as_array()?
                .iter()
                .filter_map(|p| {
                    let pair = p.as_array()?;
                    Some((
                        pair.first()?.as_u64()? as u32,
                        pair.get(1)?.as_u64()? as u32,
                    ))
                })
                .collect();
            Some(polar_spv::TfStream {
                stride,
                outputs: outs,
            })
        })
        .collect()
}

/// In-memory translator job prepared from a shader package record (`job_for_in_memory`).
pub struct PreparedJob {
    pub job: Map<String, Value>,
    pub code: Vec<u8>,
    pub c1: Vec<u8>,
}

/// Build the translator JSON job object and extract the `c1` constant buffer bytes
/// (`dmsh_build.py::job_for`).
pub fn job_for(
    key: &str,
    name: &str,
    rec: &[u8],
    work_dir: &Path,
    facts: &BTreeMap<String, Value>,
    env: &EnvOverlay,
    log: Option<&LogSink>,
) -> Result<(Map<String, Value>, Vec<u8>)> {
    let prep = job_for_in_memory(key, name, rec, Some(work_dir), facts, env, log)?;
    Ok((prep.job, prep.c1))
}

/// Build the translator JSON job object, raw shader code bytes, and `c1` constant buffer bytes.
///
/// When `work_dir` is `None`, skips writing `<key>.bin` to disk (zero-disk path for
/// `XlateRunner::InProcessRust`). When `Some(dir)`, writes `<dir>/<key>.bin` and sets `job["code"]`.
pub fn job_for_in_memory(
    key: &str,
    name: &str,
    rec: &[u8],
    work_dir: Option<&Path>,
    facts: &BTreeMap<String, Value>,
    env: &EnvOverlay,
    log: Option<&LogSink>,
) -> Result<PreparedJob> {
    let ci = memmem::find(rec, &CTL_MAGIC_BYTES).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{key}: control magic 0x98761234 not found in record"
        ))
    })?;
    if ci < 0x38 {
        return Err(PolarError::InvalidInput(format!(
            "{key}: control section starts before +0x38 ({ci:#x})"
        )));
    }
    let stage = name.get(..2).ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{key}: package file name {name:?} shorter than 2 chars"
        ))
    })?;
    let ctl = &rec[ci..];
    let raw_code = &rec[0x38..ci];
    let mut extra = Map::new();
    let code_bytes: Vec<u8>;
    let c1: Vec<u8>;

    if ampere::is_nvn2(ctl) {
        c1 = ampere::c1_segment(ctl, raw_code).to_vec();
        let ilen = ampere::inst_len(ctl).min(raw_code.len());
        code_bytes = raw_code[..ilen].to_vec();
        extra.insert("arch".to_owned(), Value::String("sm86".to_owned()));
        let stage_bank = match stage {
            "vs" => Some(25),
            "hs" | "ms" => Some(26),
            "ds" => Some(27),
            "gs" => Some(28),
            "ps" => Some(29),
            _ => None,
        };
        if let Some(sb) = stage_bank {
            extra.insert("stage_bank".to_owned(), json!(sb));
        }
        if stage == "cs" {
            let need = 0xbcusize;
            if ctl.len() < need {
                return Err(PolarError::InvalidInput(format!(
                    "{key}: NVN2 compute control section shorter than {need:#x}"
                )));
            }
            let c_ba = le_u16(ctl, 0xba).unwrap_or(0);
            extra.insert(
                "nvn2_cs".to_owned(),
                json!([
                    ctl[0xb1],
                    ctl[0xb2],
                    ctl[0xb3],
                    c_ba,
                    u32::from(ctl[0xa9]) * 4,
                    ctl[0xb4],
                    ctl[0xb5],
                ]),
            );
        }
    } else {
        let c1o = le_u32(ctl, 0x700).ok_or_else(|| {
            PolarError::InvalidInput(format!("{key}: control section missing +0x700"))
        })? as usize;
        let c1t = le_u32(ctl, 0x704).ok_or_else(|| {
            PolarError::InvalidInput(format!("{key}: control section missing +0x704"))
        })? as usize;
        let start = 0x38usize.saturating_add(c1o);
        let end = 0x38usize.saturating_add(c1t);
        let mut c1_cur = if start <= end && end <= rec.len() {
            rec[start..end].to_vec()
        } else {
            Vec::new()
        };
        let mut code_owned: Option<Vec<u8>> = None;
        if stage == "vs" {
            if let Some((merged, ab_c1)) = vertex_ab(key, raw_code, ctl)? {
                code_owned = Some(merged);
                c1_cur = ab_c1;
            }
        }
        let cur_slice: &[u8] = code_owned.as_deref().unwrap_or(raw_code);
        let stripped: &[u8] = if stage != "cs" {
            cur_slice.get(0x30..).unwrap_or(&[])
        } else if cur_slice.get(..4) == Some(&CS_MAGIC_BYTES) {
            let pad = cur_slice.get(0x30..0x100).unwrap_or(&[]);
            if pad.iter().any(|&b| b != 0) {
                return Err(PolarError::InvalidInput(format!(
                    "{key}: compute code area +0x30..+0x100 is not all zero, so the instructions do not start at +0x100"
                )));
            }
            cur_slice.get(0x100..).unwrap_or(&[])
        } else {
            cur_slice
        };
        if matches!(stage, "vs" | "gs") {
            if let Some(tf) = tf_layout(key, ctl, log) {
                extra.insert("tf".to_owned(), tf_layout_to_json(&tf));
            }
        }
        if stage == "ps" && early_fragment_tests(ctl, stripped) {
            extra.insert("early_fragment_tests".to_owned(), Value::Bool(true));
        }
        code_bytes = stripped.to_vec();
        c1 = c1_cur;
    }

    let mut j = Map::new();
    j.insert("key".to_owned(), Value::String(key.to_owned()));
    j.insert("stage".to_owned(), Value::String(stage.to_owned()));
    if let Some(dir) = work_dir {
        let cp = dir.join(format!("{key}.bin"));
        fs::write(&cp, &code_bytes)
            .map_err(|e| PolarError::io(format!("writing {}", cp.display()), e))?;
        j.insert("code".to_owned(), Value::String(cp.display().to_string()));
    }
    j.insert("tex".to_owned(), Value::Object(Map::new()));
    j.insert("img".to_owned(), Value::Object(Map::new()));
    j.insert("attr".to_owned(), Value::Object(Map::new()));
    j.insert("fout".to_owned(), Value::Object(Map::new()));
    j.insert("c1".to_owned(), Value::String(hex_lower(&c1)));
    for (k, v) in extra {
        j.insert(k, v);
    }
    let debug = env.get("XLATE_DEBUG").unwrap_or("1") != "0";
    let reduced = env.get("XLATE_REDUCED").unwrap_or("1") == "1";
    j.insert("debug".to_owned(), Value::Bool(debug));
    j.insert("reduced".to_owned(), Value::Bool(reduced));

    match facts.get(key) {
        None => {
            j.insert("no_facts".to_owned(), Value::Bool(true));
        }
        Some(Value::Object(map)) => {
            for (k, v) in map {
                j.insert(k.clone(), v.clone());
            }
        }
        Some(_) => {}
    }
    Ok(PreparedJob {
        job: j,
        code: code_bytes,
        c1,
    })
}

fn decode_tex_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_[ti]\w*?_(?:cb(\d+)|tcb)_([0-9A-F]+)").ok())
        .as_ref()
}

fn is_img_name_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_i").ok()).as_ref()
}

fn const_sampler_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_t\w*?_(?:cb(\d+)|tcb)_([0-9A-F]+)").ok())
        .as_ref()
}

fn ubo_tex_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_t\w*?_cb(\d+)_([0-9A-F]+)").ok())
        .as_ref()
}

fn c2_array_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+_t\w*?_cb(\d+)_([0-9A-F]+)$").ok())
        .as_ref()
}

/// Decode texture/image/sampler slots from a Ryujinx handle name (`dmsh_build.py::decode_tex`).
pub fn decode_tex(name: &str, abi: &DmshAbi) -> Option<(Option<i32>, Option<i32>, u32)> {
    let caps = decode_tex_re()?.captures(name)?;
    let slots: i64 = match caps.get(1) {
        Some(m) => m.as_str().parse::<i64>().ok()?,
        None => -1,
    };
    let h = u32::from_str_radix(caps.get(2)?.as_str(), 16).ok()?;
    let tb: i64 = if slots >= 0 { slots & 0xffff } else { 2 };
    let sb: i64 = if slots >= 0 && (slots >> 16) != 0 {
        (slots >> 16) - 1
    } else {
        tb
    };
    let o0 = h & 0x3fff;
    let o1 = (h >> 14) & 0x3fff;
    let ty = h >> 28;
    let slot = |word: u32, base: u32, cb: i64| -> Option<i32> {
        let byte = word * 4;
        if cb == 2 && byte >= base && (byte - base).is_multiple_of(abi.c2_row) {
            Some(((byte - base) / abi.c2_row) as i32)
        } else {
            None
        }
    };
    let words: &[u32] = if ty != 0 { &[o0, o1] } else { &[o0] };
    if is_img_name_re()?.is_match(name) {
        let img_end = abi.c2_img + abi.c2_row * abi.c2_img_slots;
        let t = words.iter().copied().find_map(|x| {
            let b = x * 4;
            if b >= abi.c2_img && b < img_end {
                slot(x, abi.c2_img, tb)
            } else {
                None
            }
        });
        return Some((t, None, ty));
    }
    let tw: &[u32] = if ty == 3 { &[o0] } else { words };
    let mut t = tw.iter().copied().find_map(|x| {
        if x * 4 < abi.c2_septex {
            slot(x, abi.c2_tex, tb)
        } else {
            None
        }
    });
    if t.is_none() {
        t = tw.iter().copied().find_map(|x| {
            if x * 4 < abi.c2_samp {
                slot(x, abi.c2_septex, tb).map(|s| abi.septex_slot0 as i32 + s)
            } else {
                None
            }
        });
    }
    let s = if ty != 3 {
        words.iter().copied().find_map(|x| {
            if x * 4 >= abi.c2_samp {
                slot(x, abi.c2_samp, sb)
            } else {
                None
            }
        })
    } else {
        None
    };
    Some((t, s, ty))
}

/// Constant sampler ID of a type-3 handle (`dmsh_build.py::const_sampler`).
pub fn const_sampler(name: &str) -> Option<i32> {
    let caps = const_sampler_re()?.captures(name)?;
    let h = u32::from_str_radix(caps.get(2)?.as_str(), 16).ok()?;
    if (h >> 28) == 3 {
        Some(((h >> 14) & 0x3fff) as i32)
    } else {
        None
    }
}

/// Sampler half of `decode_ubo_tex`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UboSampler {
    ConstId(i32),
    UboSlot { slot: i32, byte_off: u32 },
}

/// Bindless UBO texture handle decoding (`dmsh_build.py::decode_ubo_tex`).
pub fn decode_ubo_tex(name: &str) -> Option<((i32, u32), UboSampler)> {
    let caps = ubo_tex_re()?.captures(name)?;
    let slots = caps.get(1)?.as_str().parse::<u64>().ok()?;
    let h = u32::from_str_radix(caps.get(2)?.as_str(), 16).ok()?;
    let tb = (slots & 0xffff) as i64;
    let sb = if (slots >> 16) != 0 {
        (slots >> 16) as i64 - 1
    } else {
        tb
    };
    let o0 = h & 0x3fff;
    let o1 = (h >> 14) & 0x3fff;
    let ty = h >> 28;
    if !(3..=16).contains(&tb) || !matches!(ty, 0 | 1 | 3) || (ty == 1 && !(3..=16).contains(&sb)) {
        return None;
    }
    let tex = ((tb - 3) as i32, o0 * 4);
    let samp = if ty == 3 {
        UboSampler::ConstId(o1 as i32)
    } else if ty != 0 {
        UboSampler::UboSlot {
            slot: (sb - 3) as i32,
            byte_off: o1 * 4,
        }
    } else {
        UboSampler::UboSlot {
            slot: (tb - 3) as i32,
            byte_off: o0 * 4,
        }
    };
    Some((tex, samp))
}

/// C2 handle array decoding (`dmsh_build.py::c2_array`).
pub fn c2_array(name: &str, ty: &str) -> Option<(u32, Option<u32>)> {
    let trimmed = name.strip_suffix("Smplr").unwrap_or(name);
    let caps = c2_array_re()?.captures(trimmed)?;
    if !ty.starts_with("array<") {
        return None;
    }
    let slots = caps.get(1)?.as_str().parse::<u64>().ok()?;
    let h = u32::from_str_radix(caps.get(2)?.as_str(), 16).ok()?;
    if (h >> 28) == 0 && slots == 2 {
        return Some(((h & 0x3fff) * 4, None));
    }
    if (h >> 28) == 1 && (slots & 0xffff) == 2 && (slots >> 16) == 3 {
        return Some(((h & 0x3fff) * 4, Some(((h >> 14) & 0x3fff) * 4)));
    }
    None
}

/// Load `shader_pairs.tsv` and optional `pso_pairs.tsv` (`dmsh_build.py::load_pairs`).
pub fn load_pairs(game: &Game, package: &Path) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut pairs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for table in ["shader_pairs.tsv", "pso_pairs.tsv"] {
        let mut path = game.table(table);
        if table == "pso_pairs.tsv" && !path.is_file() {
            let abs_pkg = fs::canonicalize(package).unwrap_or_else(|_| package.to_path_buf());
            if let Some(parent) = abs_pkg.parent() {
                path = parent.join(table);
            }
        }
        if table == "pso_pairs.tsv" && !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path)
            .map_err(|e| PolarError::io(format!("reading {}", path.display()), e))?;
        for ln in text.lines() {
            let t = ln.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            let mut it = t.split_whitespace();
            if let (Some(v), Some(p)) = (it.next(), it.next()) {
                pairs.entry(v.to_owned()).or_default().insert(p.to_owned());
            }
        }
    }
    Ok(pairs)
}

/// Expand requested keys with their available paired pixel shaders (`dmsh_build.py::build_keys`).
pub fn build_keys(
    want: &BTreeSet<String>,
    locations: &BTreeSet<String>,
    pairs: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<String> {
    if want.is_empty() {
        return locations.iter().cloned().collect();
    }
    let mut all = want.clone();
    for vs in want {
        if let Some(ps_set) = pairs.get(vs) {
            for ps in ps_set {
                if locations.contains(ps) {
                    all.insert(ps.clone());
                }
            }
        }
    }
    all.into_iter().collect()
}

/// Compute the 16-hex key of one `BTCDBTCD` record (`vk_android_build.py::record_key`).
pub fn record_key(rec: &[u8], skip: KeySkip) -> Option<String> {
    if rec.len() < 0x38 || rec.get(..8) != Some(REC_SEP.as_slice()) {
        return None;
    }
    let tl = le_u32(rec, 0x28)? as usize;
    let cl = le_u32(rec, 0x2c)? as usize;
    if tl < 0x24 || 0x38usize.checked_add(cl)?.checked_add(tl)? > rec.len() {
        return None;
    }
    let code = &rec[0x38..0x38 + cl];
    let ctl = &rec[0x38 + cl..0x38 + cl + tl];
    Some(skey(ctl, code, skip))
}

/// Shader location map (`key -> (package_file_name, record_index)`).
pub type LocationMap = BTreeMap<String, (String, usize)>;

/// Locate every requested key's `(file_name, record_index)` in the shader package by hash
/// (`vk_android_build.py::locate`).
///
/// Records are read lazily: if every key is already at its `shader_map.tsv` location,
/// only those records are read and hashed. Otherwise the package is indexed once by `(stage, key)`.
pub fn locate<F>(
    keys: &[String],
    loc: &LocationMap,
    file_counts: &BTreeMap<String, usize>,
    mut read_rec: F,
    skip: KeySkip,
) -> Result<(LocationMap, Vec<String>)>
where
    F: FnMut(&str, usize) -> Result<Vec<u8>>,
{
    let mut found: BTreeMap<String, (String, usize)> = BTreeMap::new();
    let mut bad: Vec<String> = Vec::new();
    let mut index: Option<HashMap<(String, String), (String, usize)>> = None;

    for k in keys {
        let Some((name, i)) = loc.get(k) else {
            bad.push(format!("{k}: not in shader_map.tsv"));
            continue;
        };
        if let Some(&cnt) = file_counts.get(name) {
            if *i < cnt {
                let rec = read_rec(name, *i)?;
                if record_key(&rec, skip).as_deref() == Some(k.as_str()) {
                    found.insert(k.clone(), (name.clone(), *i));
                    continue;
                }
            }
        }
        let idx_map = match index.as_ref() {
            Some(m) => m,
            None => {
                let mut m = HashMap::new();
                for (n, &cnt) in file_counts {
                    let st = n.get(..2).unwrap_or("").to_owned();
                    for j in 0..cnt {
                        let rec = read_rec(n, j)?;
                        if let Some(rk) = record_key(&rec, skip) {
                            m.entry((st.clone(), rk)).or_insert_with(|| (n.clone(), j));
                        }
                    }
                }
                index = Some(m);
                match index.as_ref() {
                    Some(m) => m,
                    None => unreachable!(),
                }
            }
        };
        let st = name.get(..2).unwrap_or("").to_owned();
        if let Some(hit) = idx_map.get(&(st, k.clone())) {
            found.insert(k.clone(), hit.clone());
        } else {
            bad.push(format!(
                "{k}: not in the package (the map has it as {name}#{i})"
            ));
        }
    }
    Ok((found, bad))
}

pub fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn hex_decode(s: &str) -> Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return Err(PolarError::InvalidInput(format!(
            "odd-length hex string ({} chars)",
            s.len()
        )));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    for pair in b.as_chunks::<2>().0 {
        let hi = from_hex_nibble(pair[0]).ok_or_else(|| {
            PolarError::InvalidInput(format!("invalid hex byte {:?}", pair[0] as char))
        })?;
        let lo = from_hex_nibble(pair[1]).ok_or_else(|| {
            PolarError::InvalidInput(format!("invalid hex byte {:?}", pair[1] as char))
        })?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

#[inline]
fn from_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
