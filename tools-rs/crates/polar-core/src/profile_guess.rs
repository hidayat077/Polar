//! Provisional game profile inference from ExeFS and RomFS (port of `dm/games/profile_guess.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use memchr::memmem;
use regex::bytes::Regex as BytesRegex;
use regex::Regex;

use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};
use crate::romfs::RomFs;
use crate::romfs_image::ARTIFACTS;
use crate::{nso, nso_syms};

pub const APP_POOL: u64 = 0xCD50_0000;
pub const OUNCE_POOL: u64 = 0x2_4000_0000;
pub const MIB: u64 = 1 << 20;
pub const HEAP_API: &str = "_ZN2nn2os17SetMemoryHeapSizeEm";
pub const GLSLC_MAGIC: &[u8; 4] = b"\x91\x68\x86\x19";
pub const GL_FILES: &[&str] = &[".mvgl", ".vert", ".frag"];
pub const STDALLOC_LATER: u64 = 0x1000_0000;
pub const NODE_AREA: u64 = 0x03E0_0000;
pub const HEAP_CHECK_STDALLOC: u64 = 0x4000_0000;

const MAGICS: &[(&[u8], &str)] = &[
    (b"UnityFS\0", "UnityFS"),
    (b"UnityWeb", "UnityWeb"),
    (b"UnityRaw", "UnityRaw"),
    (b"BNSH", "BNSH"),
    (b"BAHS", "BAHS"),
    (b"SARC", "SARC"),
    (b"Yaz0", "Yaz0"),
    (b"\x28\xb5\x2f\xfd", "zstd"),
    (b"FRES", "bfres"),
    (b"BNTX", "BNTX"),
    (b"BWAV", "BWAV"),
    (b"FSAR", "BFSAR"),
    (b"CPK ", "CRI CPK"),
    (b"CRID", "CRI USM"),
    (b"@UTF", "CRI UTF"),
    (b"AKPK", "Wwise pck"),
    (b"BKHD", "Wwise bnk"),
    (b"FSB5", "FMOD"),
    (b"\x89PNG", "PNG"),
    (b"RIFF", "RIFF"),
    (b"OggS", "Ogg"),
    (b"PK\x03\x04", "zip"),
    (b"NSO0", "NSO"),
    (b"\x03\x02\x23\x07", "SPIR-V"),
    (b"ONEPACK\0", "Trinity pack"),
    (b"ARC\0", "MT Framework ARC"),
    (b"SCNE", "Bezel Engine archive"),
    (b"XNB", "XNB"),
    (b"pkzl", "PlatinumGames PKZ"),
];

const MARKERS: &[(&[u8], &str)] = &[
    (b"nvnBootstrapLoader", "NVN"),
    (b"vkCreateInstance", "Vulkan"),
    (b"eglGetProcAddress", "EGL / OpenGL"),
    (b"global-metadata.dat", "Unity IL2CPP"),
    (b"UnityEngine", "Unity"),
    (b"sead::", "Nintendo sead"),
    (b"agl::", "Nintendo agl"),
    (b"gsys::", "Nintendo gsys"),
    (b"Unreal", "Unreal"),
    (b"UE4", "Unreal 4"),
    (b"Havok", "Havok"),
    (b"CRIWARE", "CRIWARE"),
    (b"Wwise", "Wwise"),
    (b"MonoGame.Framework", "MonoGame"),
    (b"FMOD mixer", "FMOD"),
];

const GPU_DRIVERS: &[&str] = &["NintendoSDK_OpenGL", "NintendoSDK_Vulkan"];

/// Facts extracted for one ExeFS NSO module.
#[derive(Debug, Clone)]
pub struct ModuleFacts {
    pub bid: String,
    pub sizes: [usize; 3],
    pub bss: usize,
    pub far: bool,
    pub imports: BTreeSet<String>,
    pub exports: BTreeSet<String>,
    pub comps: BTreeSet<String>,
    pub kind: String,
}

/// Summary statistics extracted from a game's RomFS (or `romfs_manifest.tsv`).
#[derive(Debug, Clone, Default)]
pub struct RomFsFacts {
    pub count: usize,
    pub bytes: u64,
    pub exts: BTreeMap<String, usize>,
    pub mags: BTreeMap<String, usize>,
    pub root: BTreeSet<String>,
    pub biggest: (u64, String),
}

/// Aggregate facts gathered from ExeFS + RomFS.
#[derive(Debug, Clone)]
pub struct Facts {
    pub mods: BTreeMap<String, ModuleFacts>,
    pub ounce: bool,
    pub sdk: u32,
    pub sdkver: BTreeSet<String>,
    pub comps: BTreeSet<String>,
    pub unity: BTreeSet<String>,
    pub glslc: usize,
    pub glsl_src: usize,
    pub gl_names: usize,
    pub gl_src: usize,
    pub main_markers: BTreeSet<String>,
    pub sysres: u64,
    pub program: Option<u64>,
    pub romfs: RomFsFacts,
}

/// Module load order on Horizon: `main`, `subsdk0..N`, `sdk`.
pub fn load_order(name: &str) -> (bool, bool, u32) {
    let sub_num = name
        .strip_prefix("subsdk")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    (name != "main", name == "sdk", sub_num)
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    memmem::find(haystack, needle).is_some()
}

fn count_subslice(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() {
        return 0;
    }
    memmem::find_iter(haystack, needle).count()
}

/// Count complete embedded GLSL source strings (`#version ... void main(`).
pub fn glsl_sources(img: &[u8]) -> usize {
    let Ok(main_re) = BytesRegex::new(r"\bvoid\s+main\s*\(") else {
        return 0;
    };
    let mut count = 0usize;
    let mut pos = 0usize;
    while let Some(rel) = memmem::find(&img[pos..], b"#version ") {
        let start = pos + rel;
        let end = memchr::memchr(0, &img[start..])
            .map(|n| start + n)
            .unwrap_or(img.len());
        if main_re.is_match(&img[start..end]) {
            count += 1;
        }
        pos = end.max(start + 9);
    }
    count
}

fn module_kind(comps: &BTreeSet<String>, exports: &BTreeSet<String>) -> String {
    if let Some(first) = comps.iter().next() {
        return first.clone();
    }
    if exports.iter().any(|s| s.starts_with("glslc")) {
        return "GLSLC".to_owned();
    }
    let mut counts = BTreeMap::<String, usize>::new();
    for s in exports {
        *counts.entry(nso_syms::area(s)).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        .map(|(k, _)| k)
        .unwrap_or_else(|| "?".to_owned())
}

/// Read `(system_resource_size, program_id)` from `main.npdm` bytes.
pub fn parse_npdm_meta(bytes: &[u8]) -> (u64, Option<u64>) {
    let sysres = if bytes.len() >= 0x18 && &bytes[..4] == b"META" {
        u64::from(u32::from_le_bytes([
            bytes[0x14],
            bytes[0x15],
            bytes[0x16],
            bytes[0x17],
        ]))
    } else {
        0
    };
    let prog = bytes
        .windows(4)
        .position(|w| w == b"ACI0")
        .and_then(|pos| bytes.get(pos + 0x10..pos + 0x18))
        .map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]));
    (sysres, prog)
}

/// Gather profile facts from an ExeFS path and a RomFS path (or `romfs_manifest.tsv`).
/// Both `exefs` and `romfs` accept plain directories, `DMROMFS1` images, or `.nup:` paths.
pub fn facts_of(exefs_path: &str, romfs_path: &str, env: &EnvOverlay) -> Result<Facts> {
    let exefs = RomFs::open(exefs_path, env)?;
    let comp_re = BytesRegex::new(r"^NintendoSDK_[A-Za-z0-9_]+-[0-9_]+")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let sdk_re = BytesRegex::new(r"^(?i)NintendoSDK_nnSdk-(?:[A-Za-z]+_)?([0-9][0-9_]*)")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let mw_re = BytesRegex::new(r"^SDK MW\+Nintendo\+([\w]+-[0-9_]+)")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;
    let unity_re = BytesRegex::new(r"20[12][0-9]\.[0-9]+\.[0-9]+f[0-9]")
        .map_err(|e| PolarError::InvalidInput(e.to_string()))?;

    let mut mods = BTreeMap::new();
    let mut ounce = false;
    let mut sdkver = BTreeSet::new();
    let mut comps_all = BTreeSet::new();
    let mut unity = BTreeSet::new();
    let mut glslc = 0usize;
    let mut glsl_src = 0usize;
    let mut gl_names = 0usize;
    let mut gl_src = 0usize;
    let mut main_markers = BTreeSet::new();

    for (name, is_dir) in exefs.list_dir("")? {
        if is_dir {
            continue;
        }
        let head = exefs.read_prefix(&name, 4)?;
        if head != b"NSO0" {
            continue;
        }
        let raw = exefs.read_bytes(&name)?;
        let m = nso::load_with_env(&raw, &name, env)?;
        let syms = nso_syms::dynsyms(&m.image)?;
        let end = (((m.image.len() + m.bss + 0x3FFF) & !0x3FFF) + 0x4000 + 0xFFFF) & !0xFFFF;

        let mut imports = BTreeSet::new();
        let mut exports = BTreeSet::new();
        for s in syms {
            if !s.defined {
                imports.insert(s.name);
            } else if matches!(s.bind, 1 | 2) {
                exports.insert(s.name);
            }
        }

        let mut mcomps = BTreeSet::new();
        for pos in memmem::find_iter(&m.image, b"NintendoSDK_") {
            let window = &m.image[pos..(pos + 128).min(m.image.len())];
            if let Some(mat) = comp_re.find(window) {
                let s = String::from_utf8_lossy(mat.as_bytes());
                if !s.starts_with("NintendoSDK_nnSdk") {
                    if let Some((prefix, _)) = s.rsplit_once('-') {
                        mcomps.insert(prefix.to_owned());
                    }
                }
            }
        }
        for pos in memmem::find_iter(&m.image, b"nnSdk-") {
            if pos >= 12 {
                let start = pos - 12;
                let window = &m.image[start..(start + 128).min(m.image.len())];
                if let Some(cap) = sdk_re.captures(window) {
                    if let Some(v) = cap.get(1) {
                        sdkver.insert(String::from_utf8_lossy(v.as_bytes()).into_owned());
                    }
                }
            }
        }
        if name == "sdk" {
            ounce = contains_subslice(&m.image, b"spec: Ounce");
        }
        for pos in memmem::find_iter(&m.image, b"SDK MW+Nintendo+") {
            let window = &m.image[pos..(pos + 128).min(m.image.len())];
            if let Some(cap) = mw_re.captures(window) {
                if let Some(v) = cap.get(1) {
                    comps_all.insert(String::from_utf8_lossy(v.as_bytes()).into_owned());
                }
            }
        }
        if name == "main" {
            for mat in unity_re.find_iter(&m.image) {
                unity.insert(String::from_utf8_lossy(mat.as_bytes()).into_owned());
            }
            glslc = count_subslice(&m.image, GLSLC_MAGIC);
            glsl_src = glsl_sources(&m.image);
            gl_names = count_subslice(&m.image, b"glShaderSource");
            gl_src = memmem::find_iter(&m.image, b"\x00#version ")
                .filter(|&p| m.image.get(p + 10).is_some_and(u8::is_ascii_digit))
                .count();
            for &(pat, mname) in MARKERS {
                if contains_subslice(&m.image, pat) {
                    main_markers.insert(mname.to_owned());
                }
            }
        }

        let kind = match name.as_str() {
            "main" => "the game".to_owned(),
            "sdk" => "nnSdk".to_owned(),
            "rtld" => "rtld".to_owned(),
            _ => module_kind(&mcomps, &exports),
        };
        mods.insert(
            name,
            ModuleFacts {
                bid: m.build_id_hex16(),
                sizes: [m.segments[0].1, m.segments[1].1, m.segments[2].1],
                bss: m.bss,
                far: end > 0x0700_0000,
                imports,
                exports,
                comps: mcomps,
                kind,
            },
        );
    }

    let (sysres, program) = if exefs.is_file("main.npdm") {
        parse_npdm_meta(&exefs.read_bytes("main.npdm")?)
    } else {
        (0, None)
    };
    let sdk = sdkver
        .iter()
        .filter_map(|v| v.split('_').next()?.parse::<u32>().ok())
        .min()
        .unwrap_or(0);

    let mut romfs_facts = RomFsFacts::default();
    let mut record_romfs_entry = |rel: &str, size: u64, head: &[u8]| {
        romfs_facts.count += 1;
        romfs_facts.bytes += size;
        let trimmed = rel.trim_start_matches('/');
        let parts: Vec<&str> = trimmed.split('/').collect();
        if parts.len() == 1 && !parts[0].is_empty() {
            romfs_facts.root.insert(parts[0].to_owned());
        }
        let ext = Path::new(trimmed)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()))
            .unwrap_or_default();
        let ext_key = if ext.is_empty() {
            "(none)".to_owned()
        } else {
            ext
        };
        *romfs_facts.exts.entry(ext_key).or_insert(0) += 1;
        if (size, trimmed.to_owned()) > romfs_facts.biggest {
            romfs_facts.biggest = (size, trimmed.to_owned());
        }
        if let Some(&(_, mag_name)) = MAGICS.iter().find(|&&(m, _)| head.starts_with(m)) {
            *romfs_facts.mags.entry(mag_name.to_owned()).or_insert(0) += 1;
        }
    };

    let rom_p = Path::new(romfs_path);
    if rom_p.is_file() && !crate::romfs::Image::is_image(rom_p) {
        let text = fs::read_to_string(rom_p)
            .map_err(|e| PolarError::io(format!("reading {}", rom_p.display()), e))?;
        for line in text.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let mut cols = line.split('\t');
            if let (Some(path), Some(size_s), Some(hex_s)) = (cols.next(), cols.next(), cols.next())
            {
                let size = size_s.parse::<u64>().unwrap_or(0);
                let head = decode_hex(hex_s);
                record_romfs_entry(path, size, &head);
            }
        }
    } else {
        let rfs = RomFs::open(romfs_path, env)?;
        for f in rfs.walk_files()? {
            let leaf = f.rel_path.rsplit('/').next().unwrap_or(&f.rel_path);
            if ARTIFACTS.contains(&leaf) {
                continue;
            }
            let head = rfs.read_prefix(&f.rel_path, 32)?;
            record_romfs_entry(&f.rel_path, f.size, &head);
        }
    }

    Ok(Facts {
        mods,
        ounce,
        sdk,
        sdkver,
        comps: comps_all,
        unity,
        glslc,
        glsl_src,
        gl_names,
        gl_src,
        main_markers,
        sysres,
        program,
        romfs: romfs_facts,
    })
}

/// Infer provisional `game.tsv` keys `(key, value, reason)` in profile order.
pub fn guess(f: &Facts, hooks: &BTreeSet<String>) -> Result<Vec<(String, String, String)>> {
    let main = f
        .mods
        .get("main")
        .ok_or_else(|| PolarError::InvalidInput("ExeFS has no main module".to_owned()))?;
    let imp = &main.imports;

    let mut mod_names: Vec<&String> = f.mods.keys().filter(|m| m.as_str() != "rtld").collect();
    mod_names.sort_by_key(|m| load_order(m));

    let mut keep = Vec::new();
    let mut drop_list = Vec::new();
    for name in mod_names {
        let m = &f.mods[name];
        let needed_by_main = m
            .exports
            .iter()
            .any(|sym| imp.contains(sym) && !hooks.contains(sym));
        if matches!(name.as_str(), "main" | "sdk")
            || (needed_by_main && !GPU_DRIVERS.contains(&m.kind.as_str()))
        {
            keep.push(name.clone());
        } else {
            drop_list.push(format!("{name} ({})", m.kind));
        }
    }

    let mods_reason = if drop_list.is_empty() {
        "every module main imports from".to_owned()
    } else {
        format!(
            "not loaded, main takes nothing from them the host does not supply: {}",
            drop_list.join(", ")
        )
    };

    let giant: u64 = f
        .mods
        .iter()
        .filter(|(n, m)| keep.contains(n) && m.far)
        .map(|(_, m)| m.bss as u64)
        .sum();
    let heap_api = imp.contains(HEAP_API);
    let pool = if f.ounce { OUNCE_POOL } else { APP_POOL };

    let (mut mem_reserve, mut mem_alias, mem_reason) = if f.sysres != 0 {
        let detail = if heap_api {
            "sets a heap: a 5 GB block with a large alias region; the heap check sizes the heap region from the heap the game asks for"
        } else {
            "never sets a heap: a 5 GB block with a 4.375 GB alias region, where the game maps its memory itself"
        };
        (
            0x1_4000_0000u64,
            0x1_1800_0000u64,
            format!(
                "the NPDM declares {} MB of system resource (virtual address memory) and main {detail}",
                f.sysres / MIB
            ),
        )
    } else {
        let heap = if heap_api {
            let avail = pool.saturating_sub(64 * MIB + giant);
            let rounded = avail.div_ceil(0x1000_0000) * 0x1000_0000;
            rounded.max(0x1000_0000)
        } else {
            0x1000_0000
        };
        let reason = if heap_api {
            let bss_part = if giant > 0 {
                format!(
                    " \u{2212} {} MB of bss (counted as used memory)",
                    giant / MIB
                )
            } else {
                String::new()
            };
            format!(
                "main sets a heap of at most the pool \u{2212} 64 MB{bss_part}: a {} MB heap region",
                heap / MIB
            )
        } else {
            "main never sets a heap (its memory is its own bss): a 256 MB heap region".to_owned()
        };
        (0x3000_0000u64 + heap, 0x1000_0000u64, reason)
    };

    let mut out = vec![
        ("modules".to_owned(), keep.join(" "), mods_reason),
        (
            "mem_reserve".to_owned(),
            format!("{mem_reserve:#x}"),
            mem_reason,
        ),
        (
            "mem_alias".to_owned(),
            format!("{mem_alias:#x}"),
            String::new(),
        ),
        (
            "mem_stack".to_owned(),
            "0x10000000".to_owned(),
            String::new(),
        ),
        (
            "app_pool".to_owned(),
            format!("0x{pool:X}"),
            if f.ounce {
                "the sdk is built for the Switch 2 (spec: Ounce): its 9 GB pool".to_owned()
            } else {
                String::new()
            },
        ),
        (
            "sys_resource".to_owned(),
            format!("{:#x}", f.sysres),
            if f.sysres != 0 {
                format!("the NPDM declares {} MB of system resource", f.sysres / MIB)
            } else {
                "the NPDM declares 0 MB of system resource: IsVirtualAddressMemoryEnabled is false, as on Horizon (Big Brain Academy: Brain vs. Brain sets a heap only then)".to_owned()
            },
        ),
    ];

    let is_ue = (f.main_markers.contains("Unreal") || f.main_markers.contains("Unreal 4"))
        && f.romfs.exts.get(".pak").copied().unwrap_or(0) > 0
        && imp.contains("nvnBootstrapLoader");
    if is_ue {
        out.push((
            "shader_groups".to_owned(),
            "ShaderArchive-Global-=global ShaderArchive-=game".to_owned(),
            "the decoded shader code archives: the engine's global shaders and the game's material shaders".to_owned(),
        ));
    }
    if is_ue && f.sysres != 0 {
        mem_reserve = 0x10_2800_0000;
        mem_alias = 0x10_0000_0000;
        if let Some(row) = out.iter_mut().find(|(k, _, _)| k == "mem_reserve") {
            row.1 = format!("{mem_reserve:#x}");
            row.2 = "Unreal: nninitStartup reserves a 62 GB address region and its FMallocBinned3 takes 37 GB of it, so a 64 GB alias region for the bring-up on the Mac. The rewriter cuts the allocator in any Unreal 4 / 5 main (dm/tools/ue_malloc.py) and gives the region what the alias region has room for (dm/tools/ue_region.py), so an iPhone takes a smaller guest block, as Octopath Traveler 0's profile (docs/reference/memory.md)".to_owned();
        }
        if let Some(row) = out.iter_mut().find(|(k, _, _)| k == "mem_alias") {
            row.1 = format!("{mem_alias:#x}");
        }
    }

    // Engine preset: Hagi Wii layer
    if f.romfs.root.contains("hagi.config") {
        out.push((
            "op_mode".to_owned(),
            "handheld".to_owned(),
            "Hagi (hagi.config): the Wii pointer is the touch screen in handheld mode".to_owned(),
        ));
        out.push((
            "pad_layout".to_owned(),
            "full".to_owned(),
            "Hagi: a 3D game pad (D-pad, right stick)".to_owned(),
        ));
    }

    Ok(out)
}

/// Demangle nested Itanium C++ names (`_ZN2nn3mem17StandardAllocator10InitializeEPvmb` -> `nn::mem::StandardAllocator::Initialize`).
pub fn demangle(name: &str) -> String {
    let Some(rest) = name.strip_prefix("_ZN") else {
        return name.to_owned();
    };
    let Some((inner, _)) = rest.split_once('E') else {
        return name.to_owned();
    };
    let mut parts = Vec::new();
    let mut s = inner;
    while !s.is_empty() {
        let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            break;
        }
        let Ok(n) = digits.parse::<usize>() else {
            break;
        };
        s = &s[digits.len()..];
        if s.len() < n {
            break;
        }
        parts.push(&s[..n]);
        s = &s[n..];
    }
    if parts.is_empty() {
        name.to_owned()
    } else {
        parts.join("::")
    }
}

/// Format CLI summary lines matching `dm/games/profile_guess.py <ExeFS> <RomFS>`.
pub fn format_summary(f: &Facts, guessed: &[(String, String, String)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (n, m) in &f.mods {
        let far_tag = if m.far { " (far)" } else { "" };
        lines.push(format!(
            "{n}: {}, build {}, bss {:.1} MB{far_tag}, {} imports, {} exports",
            m.kind,
            m.bid,
            (m.bss as f64) / (MIB as f64),
            m.imports.len(),
            m.exports.len()
        ));
    }
    let spirv = f.romfs.mags.get("SPIR-V").copied().unwrap_or(0);
    lines.push(format!(
        "SDK {}, system resource {} MB, GLSLC outputs in main {}, GLSL sources {}, SPIR-V files {spirv}",
        f.sdk,
        f.sysres / MIB,
        f.glslc,
        f.glsl_src
    ));
    for (k, v, why) in guessed {
        if why.is_empty() {
            lines.push(format!("{k}\t{v}"));
        } else {
            lines.push(format!("{k}\t{v}\t# {why}"));
        }
    }
    lines
}

fn decode_hex(s: &str) -> Vec<u8> {
    let bytes = s.trim().as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if let Ok(pair) = std::str::from_utf8(&bytes[i..i + 2]) {
            if let Ok(val) = u8::from_str_radix(pair, 16) {
                out.push(val);
            }
        }
        i += 2;
    }
    out
}

/// Check if a game uses virtual address memory + heap (`va_heap`).
pub fn va_heap(sysres: u64, imports: &BTreeSet<String>) -> bool {
    sysres != 0 && imports.contains(HEAP_API)
}

/// Check whether `name` is an `vk[A-Z]*` Vulkan function import (excluding `vkGetInstanceProcAddr`).
pub fn count_vk_imports(imports: &BTreeSet<String>) -> usize {
    let Ok(re) = Regex::new(r"^vk[A-Z]") else {
        return 0;
    };
    imports
        .iter()
        .filter(|s| re.is_match(s) && s.as_str() != "vkGetInstanceProcAddr")
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demangles_itanium_names_and_orders_modules() {
        assert_eq!(
            demangle("_ZN2nn3mem17StandardAllocator10InitializeEPvmb"),
            "nn::mem::StandardAllocator::Initialize"
        );
        assert_eq!(demangle("nvnDeviceInitialize"), "nvnDeviceInitialize");

        let mut mods = vec!["sdk", "subsdk2", "subsdk0", "main", "subsdk10"];
        mods.sort_by_key(|m| load_order(m));
        assert_eq!(mods, vec!["main", "subsdk0", "subsdk2", "subsdk10", "sdk"]);
    }
}
