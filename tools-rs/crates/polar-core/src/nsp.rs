//! Plaintext NSP (PFS0 + unsigned NCA3 + IVFC RomFS) reader (port of `dm/tools/nsp.py`).
//!
//! Reads directly from a file descriptor via non-owning `pread` (never closing a
//! caller-supplied descriptor) without loading the full archive into RAM.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::cnmt;
use crate::error::{PolarError, Result};

pub const APPLICATION: u8 = cnmt::APPLICATION;
pub const ADDON: u8 = cnmt::ADDON;
pub const NONE: u32 = 0xFFFF_FFFF;
const CHUNK: usize = 1 << 20;

/// One content meta package discovered inside a plaintext NSP.
#[derive(Debug, Clone)]
pub struct Package {
    pub kind: u8,
    pub id: u64,
    pub version: u32,
    /// Relative path -> `(absolute_offset_in_nsp, size)`.
    pub files: BTreeMap<String, (u64, u64)>,
    pub cnmt_name: String,
    pub cnmt: Vec<u8>,
}

impl fmt::Display for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total: u64 = self.files.values().map(|&(_, s)| s).sum();
        let kind_str = match cnmt::type_name(self.kind) {
            Some(n) => n.to_owned(),
            None => format!("{:#x}", self.kind),
        };
        write!(
            f,
            "<{kind_str} {:016X} v{}: {} files, {} bytes>",
            self.id,
            self.version,
            self.files.len(),
            cnmt::format_commas(total)
        )
    }
}

/// Summary tuple returned alongside a synthetic NUP TOC by `nup_toc()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NupPackageSummary {
    pub kind: u8,
    pub title_id: u64,
    pub version: u32,
    pub flags: u8,
}

/// Parsed metadata of one plaintext NCA3 header.
struct ParsedNca {
    ctype: u8,
    tid: u64,
    secs: Vec<(u8, u64, u64)>,
}

enum FdOwner {
    Owned(File),
    Borrowed(RawFd),
}

impl FdOwner {
    fn raw_fd(&self) -> RawFd {
        match self {
            Self::Owned(f) => f.as_raw_fd(),
            Self::Borrowed(fd) => *fd,
        }
    }
}

/// Plaintext NSP reader backed by `pread` (zero-copy header/table traversal).
pub struct Nsp {
    fd: FdOwner,
    pub path: PathBuf,
    pub size: u64,
    pub entries: BTreeMap<String, (u64, u64)>,
    pub packages: Vec<Package>,
}

impl Nsp {
    /// Open a plaintext NSP by filesystem path.
    pub fn open(path: impl AsRef<Path>, verify: bool) -> Result<Self> {
        let p = path.as_ref();
        let file =
            File::open(p).map_err(|e| PolarError::io(format!("opening {}", p.display()), e))?;
        let meta = file
            .metadata()
            .map_err(|e| PolarError::io(format!("stating {}", p.display()), e))?;
        Self::from_owner(FdOwner::Owned(file), meta.len(), p.to_path_buf(), verify)
    }

    /// Open a plaintext NSP from a non-owning raw file descriptor (caller retains ownership).
    pub fn open_fd(fd: RawFd, size: u64, name: impl AsRef<Path>, verify: bool) -> Result<Self> {
        Self::from_owner(
            FdOwner::Borrowed(fd),
            size,
            name.as_ref().to_path_buf(),
            verify,
        )
    }

    fn from_owner(fd: FdOwner, size: u64, path: PathBuf, verify: bool) -> Result<Self> {
        if size < 0x10 {
            return Err(PolarError::InvalidInput(format!(
                "{}: too short for a PFS0",
                path.display()
            )));
        }
        let mut nsp = Self {
            fd,
            path,
            size,
            entries: BTreeMap::new(),
            packages: Vec::new(),
        };
        nsp.entries = nsp.parse_pfs0(0, size, "the NSP")?;
        nsp.packages = nsp.parse_packages(verify)?;
        Ok(nsp)
    }

    fn short_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// Read exact byte range `[off, off + n)` using non-owning `pread`.
    pub fn read_at(&self, off: u64, n: usize) -> Result<Vec<u8>> {
        let end = off.checked_add(n as u64).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: read overflow", self.short_name()))
        })?;
        if end > self.size {
            return Err(PolarError::InvalidInput(format!(
                "{}: a read outside the file",
                self.short_name()
            )));
        }
        let mut buf = vec![0u8; n];
        pread_exact(self.fd.raw_fd(), &mut buf, off, &self.short_name())?;
        Ok(buf)
    }

    /// Stream `[off, off + n)` into `out` in fixed 1 MiB chunks.
    pub fn copy_to(&self, off: u64, n: u64, out: &mut impl Write) -> Result<()> {
        let mut at = off;
        let mut rem = n;
        while rem > 0 {
            let take = usize::try_from(rem.min(CHUNK as u64)).unwrap_or(CHUNK);
            let data = self.read_at(at, take)?;
            out.write_all(&data)
                .map_err(|e| PolarError::io("writing NSP stream", e))?;
            at = at
                .checked_add(take as u64)
                .ok_or_else(|| PolarError::InvalidInput("NSP stream offset overflow".to_owned()))?;
            rem -= take as u64;
        }
        Ok(())
    }

    fn parse_pfs0(&self, base: u64, size: u64, what: &str) -> Result<BTreeMap<String, (u64, u64)>> {
        if size < 0x10 || self.read_at(base, 4)? != b"PFS0" {
            return Err(PolarError::InvalidInput(format!(
                "{}: {what} is not a plaintext PFS0",
                self.short_name()
            )));
        }
        let hdr = self.read_at(base + 4, 8)?;
        let count = u64::from(u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]));
        let strsize = u64::from(u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]));

        let table_bytes = count.checked_mul(0x18).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: {what}: PFS0 overflow", self.short_name()))
        })?;
        let header_total = 0x10u64
            .checked_add(table_bytes)
            .and_then(|v| v.checked_add(strsize))
            .ok_or_else(|| {
                PolarError::InvalidInput(format!(
                    "{}: {what}: PFS0 header overflow",
                    self.short_name()
                ))
            })?;

        if count > (1 << 20) || header_total > size {
            return Err(PolarError::InvalidInput(format!(
                "{}: {what}: the PFS0 header is cut off",
                self.short_name()
            )));
        }

        let table = self.read_at(
            base + 0x10,
            usize::try_from(table_bytes)
                .map_err(|_| PolarError::InvalidInput("PFS0 table too large".to_owned()))?,
        )?;
        let strings = self.read_at(
            base + 0x10 + table_bytes,
            usize::try_from(strsize)
                .map_err(|_| PolarError::InvalidInput("PFS0 string table too large".to_owned()))?,
        )?;

        let data_base = base
            .checked_add(header_total)
            .ok_or_else(|| PolarError::InvalidInput("PFS0 data base overflow".to_owned()))?;
        let data_limit = size - header_total;
        let mut out = BTreeMap::new();

        for i in 0..usize::try_from(count).unwrap_or(0) {
            let o = i * 0x18;
            let off = read_u64_le(&table, o)?;
            let n = read_u64_le(&table, o + 8)?;
            let name_off = usize::try_from(read_u32_le(&table, o + 16)?)
                .map_err(|_| PolarError::InvalidInput("PFS0 name offset overflow".to_owned()))?;
            let end_in_data = off.checked_add(n);
            if name_off >= strings.len() || end_in_data.is_none_or(|e| e > data_limit) {
                return Err(PolarError::InvalidInput(format!(
                    "{}: {what}: entry {i} is outside the PFS0",
                    self.short_name()
                )));
            }
            let tail = &strings[name_off..];
            let nul = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
            let name = String::from_utf8_lossy(&tail[..nul]).into_owned();
            if name.is_empty() || name.contains('/') || out.contains_key(&name) {
                return Err(PolarError::InvalidInput(format!(
                    "{}: {what}: a bad or repeated file name {name:?}",
                    self.short_name()
                )));
            }
            let abs_off = data_base
                .checked_add(off)
                .ok_or_else(|| PolarError::InvalidInput("PFS0 entry offset overflow".to_owned()))?;
            out.insert(name, (abs_off, n));
        }

        Ok(out)
    }

    fn parse_nca(&self, off: u64, size: u64, name: &str) -> Result<ParsedNca> {
        if size < 0xC00 {
            return Err(PolarError::InvalidInput(format!(
                "{name}: shorter than an NCA header"
            )));
        }
        let h = self.read_at(off, 0xC00)?;
        if &h[0x200..0x204] != b"NCA3" {
            return Err(PolarError::InvalidInput(format!(
                "{name}: no plain NCA3 header (an encrypted, retail NCA: this reader takes only plaintext NSPs, with no keys)"
            )));
        }
        let ctype = h[0x205];
        let tid = read_u64_le(&h, 0x210)?;
        let mut secs = Vec::new();

        for i in 0..4usize {
            let start = u64::from(read_u32_le(&h, 0x240 + 16 * i)?);
            let end = u64::from(read_u32_le(&h, 0x240 + 16 * i + 4)?);
            if start == 0 && end == 0 {
                continue;
            }
            let end_bytes = end.checked_mul(512);
            if !(6 <= start && start < end) || end_bytes.is_none_or(|eb| eb > size) {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: section {i} is outside the NCA"
                )));
            }
            let fh = &h[0x400 + 0x200 * i..0x600 + 0x200 * i];
            let fs_type = fh[2];
            let hash_type = fh[3];
            let enc = fh[4];
            if enc != 1 {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: section {i} is encrypted (type {enc}); only plaintext NCAs are read"
                )));
            }
            let sec_off = off
                .checked_add(start * 512)
                .ok_or_else(|| PolarError::InvalidInput(format!("{name}: section {i} overflow")))?;
            let sec_len = (end - start) * 512;

            if hash_type == 2 && fs_type == 1 {
                let doff = read_u64_le(fh, 0x40)?;
                let dsize = read_u64_le(fh, 0x48)?;
                if doff.checked_add(dsize).is_none_or(|e| e > sec_len) {
                    return Err(PolarError::InvalidInput(format!(
                        "{name}: section {i}: the PFS0 is outside its section"
                    )));
                }
                secs.push((1, sec_off + doff, dsize));
            } else if hash_type == 3 && fs_type == 0 {
                if &fh[8..12] != b"IVFC" {
                    return Err(PolarError::InvalidInput(format!(
                        "{name}: section {i}: no IVFC header"
                    )));
                }
                let raw_levels = read_u32_le(fh, 0x14)?;
                let levels = raw_levels.saturating_sub(1);
                if !(2..=6).contains(&levels) {
                    return Err(PolarError::InvalidInput(format!(
                        "{name}: section {i}: {levels} IVFC levels"
                    )));
                }
                let lvl_off = 0x18 + 24 * usize::try_from(levels - 1).unwrap_or(0);
                let doff = read_u64_le(fh, lvl_off)?;
                let dsize = read_u64_le(fh, lvl_off + 8)?;
                if doff.checked_add(dsize).is_none_or(|e| e > sec_len) {
                    return Err(PolarError::InvalidInput(format!(
                        "{name}: section {i}: the RomFS is outside its section"
                    )));
                }
                secs.push((0, sec_off + doff, dsize));
            } else {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: section {i}: filesystem {fs_type} with hash {hash_type} is not read"
                )));
            }
        }

        Ok(ParsedNca { ctype, tid, secs })
    }

    fn parse_romfs(&self, off: u64, size: u64, name: &str) -> Result<BTreeMap<String, (u64, u64)>> {
        if size < 0x50 {
            return Err(PolarError::InvalidInput(format!("{name}: RomFS too short")));
        }
        let hdr = self.read_at(off, 0x50)?;
        let header_size = read_u64_le(&hdr, 0)?;
        if header_size != 0x50 {
            return Err(PolarError::InvalidInput(format!(
                "{name}: bad RomFS header"
            )));
        }
        let dt = read_u64_le(&hdr, 24)?;
        let ds = read_u64_le(&hdr, 32)?;
        let ft = read_u64_le(&hdr, 56)?;
        let fs_len = read_u64_le(&hdr, 64)?;
        let data_off = read_u64_le(&hdr, 72)?;

        if dt.checked_add(ds).is_none_or(|e| e > size)
            || ft.checked_add(fs_len).is_none_or(|e| e > size)
            || data_off > size
        {
            return Err(PolarError::InvalidInput(format!(
                "{name}: RomFS tables out of bounds"
            )));
        }

        let dirs = self.read_at(
            off + dt,
            usize::try_from(ds)
                .map_err(|_| PolarError::InvalidInput(format!("{name}: RomFS dirs too large")))?,
        )?;
        let files = self.read_at(
            off + ft,
            usize::try_from(fs_len)
                .map_err(|_| PolarError::InvalidInput(format!("{name}: RomFS files too large")))?,
        )?;

        let mut out = BTreeMap::new();
        let mut seen_d = BTreeSet::new();
        let mut seen_f = BTreeSet::new();
        let data_avail = size - data_off;

        struct WalkCtx<'a> {
            name: &'a str,
            off: u64,
            data_off: u64,
            data_avail: u64,
            dirs: &'a [u8],
            files: &'a [u8],
            out: &'a mut BTreeMap<String, (u64, u64)>,
            seen_d: &'a mut BTreeSet<u32>,
            seen_f: &'a mut BTreeSet<u32>,
        }

        fn visit(ctx: &mut WalkCtx<'_>, mut d: u32, prefix: &str, depth: usize) -> Result<()> {
            if depth >= 256 {
                return Err(PolarError::InvalidInput(format!(
                    "{}: RomFS nested too deep",
                    ctx.name
                )));
            }
            while d != NONE {
                let du = usize::try_from(d).unwrap_or(usize::MAX);
                if du.checked_add(0x18).is_none_or(|e| e > ctx.dirs.len()) || !ctx.seen_d.insert(d)
                {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: bad or cyclic RomFS directory",
                        ctx.name
                    )));
                }
                let sib = read_u32_le(ctx.dirs, du + 4)?;
                let child = read_u32_le(ctx.dirs, du + 8)?;
                let first = read_u32_le(ctx.dirs, du + 12)?;
                let n = usize::try_from(read_u32_le(ctx.dirs, du + 20)?).unwrap_or(usize::MAX);
                if n > ctx.dirs.len() - du - 0x18 {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: RomFS directory name out of bounds",
                        ctx.name
                    )));
                }
                let label =
                    std::str::from_utf8(&ctx.dirs[du + 0x18..du + 0x18 + n]).map_err(|_| {
                        PolarError::InvalidInput(format!(
                            "{}: invalid UTF-8 in RomFS dir name",
                            ctx.name
                        ))
                    })?;
                if d != 0
                    && (label.is_empty() || label.contains('/') || label == "." || label == "..")
                {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: unsafe RomFS name {label:?}",
                        ctx.name
                    )));
                }
                let here = if !prefix.is_empty() && !label.is_empty() {
                    format!("{prefix}/{label}")
                } else if !prefix.is_empty() {
                    prefix.to_owned()
                } else {
                    label.to_owned()
                };

                let mut f = first;
                while f != NONE {
                    let fu = usize::try_from(f).unwrap_or(usize::MAX);
                    if fu.checked_add(0x20).is_none_or(|e| e > ctx.files.len())
                        || !ctx.seen_f.insert(f)
                    {
                        return Err(PolarError::InvalidInput(format!(
                            "{}: bad or cyclic RomFS file",
                            ctx.name
                        )));
                    }
                    let nxt = read_u32_le(ctx.files, fu + 4)?;
                    let fo = read_u64_le(ctx.files, fu + 8)?;
                    let fsize = read_u64_le(ctx.files, fu + 16)?;
                    let fn_len =
                        usize::try_from(read_u32_le(ctx.files, fu + 28)?).unwrap_or(usize::MAX);
                    if fn_len > ctx.files.len() - fu - 0x20
                        || fo.checked_add(fsize).is_none_or(|e| e > ctx.data_avail)
                    {
                        return Err(PolarError::InvalidInput(format!(
                            "{}: RomFS file out of bounds",
                            ctx.name
                        )));
                    }
                    let flabel = std::str::from_utf8(&ctx.files[fu + 0x20..fu + 0x20 + fn_len])
                        .map_err(|_| {
                            PolarError::InvalidInput(format!(
                                "{}: invalid UTF-8 in RomFS file name",
                                ctx.name
                            ))
                        })?;
                    if flabel.is_empty()
                        || flabel.contains('/')
                        || flabel == "."
                        || flabel == ".."
                        || flabel.contains('\0')
                    {
                        return Err(PolarError::InvalidInput(format!(
                            "{}: unsafe RomFS name {flabel:?}",
                            ctx.name
                        )));
                    }
                    let path = if here.is_empty() {
                        flabel.to_owned()
                    } else {
                        format!("{here}/{flabel}")
                    };
                    if ctx.out.contains_key(&path) {
                        return Err(PolarError::InvalidInput(format!(
                            "{}: {path} twice",
                            ctx.name
                        )));
                    }
                    ctx.out.insert(path, (ctx.off + ctx.data_off + fo, fsize));
                    f = nxt;
                }

                if child != NONE {
                    visit(ctx, child, &here, depth + 1)?;
                }
                d = sib;
                if d != NONE && depth == 0 {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: the RomFS root has a sibling",
                        ctx.name
                    )));
                }
            }
            Ok(())
        }

        let mut ctx = WalkCtx {
            name,
            off,
            data_off,
            data_avail,
            dirs: &dirs,
            files: &files,
            out: &mut out,
            seen_d: &mut seen_d,
            seen_f: &mut seen_f,
        };
        visit(&mut ctx, 0, "", 0)?;
        Ok(out)
    }

    fn sha256_range(&self, off: u64, size: u64) -> Result<[u8; 32]> {
        let mut hasher = Sha256::new();
        let mut at = off;
        let mut rem = size;
        while rem > 0 {
            let take = usize::try_from(rem.min(CHUNK as u64)).unwrap_or(CHUNK);
            let data = self.read_at(at, take)?;
            hasher.update(&data);
            at += take as u64;
            rem -= take as u64;
        }
        Ok(hasher.finalize().into())
    }

    fn parse_packages(&self, verify: bool) -> Result<Vec<Package>> {
        let metas: Vec<String> = self
            .entries
            .keys()
            .filter(|n| n.ends_with(".cnmt.nca"))
            .cloned()
            .collect();
        if metas.is_empty() {
            return Err(PolarError::InvalidInput(format!(
                "{}: no metadata NCA (*.cnmt.nca): not an NSP Box package",
                self.short_name()
            )));
        }
        if !self.entries.keys().all(|n| is_valid_nca_name(n)) {
            let names: Vec<&str> = self.entries.keys().map(String::as_str).collect();
            return Err(PolarError::InvalidInput(format!(
                "{}: files that are not NCAs ({}): a retail NSP carries tickets and certificates; this reader takes only plaintext NSPs",
                self.short_name(),
                names.join(", ")
            )));
        }

        let mut digests = BTreeMap::<String, [u8; 32]>::new();
        let mut claimed = BTreeSet::<String>::new();
        let mut pkgs = Vec::new();

        for mname in metas {
            claimed.insert(mname.clone());
            let &(moff, msize) = self
                .entries
                .get(&mname)
                .ok_or_else(|| PolarError::InvalidInput(format!("missing {mname}")))?;

            if verify {
                let d = match digests.get(&mname) {
                    Some(&d) => d,
                    None => {
                        let d = self.sha256_range(moff, msize)?;
                        digests.insert(mname.clone(), d);
                        d
                    }
                };
                if hex_lower(&d[..16]) != mname[..32] {
                    return Err(PolarError::InvalidInput(format!(
                        "{mname}: its content does not match its name"
                    )));
                }
            }

            let ParsedNca { ctype, tid, secs } = self.parse_nca(moff, msize, &mname)?;
            if ctype != 1 || secs.is_empty() || secs[0].0 != 1 {
                return Err(PolarError::InvalidInput(format!(
                    "{mname}: not a metadata NCA"
                )));
            }
            let cn = self.parse_pfs0(secs[0].1, secs[0].2, &mname)?;
            let Some((cname, &(coff, csize))) = cn.iter().next() else {
                return Err(PolarError::InvalidInput(format!(
                    "{mname}: expected one .cnmt"
                )));
            };
            if cn.len() != 1 || !cname.ends_with(".cnmt") {
                return Err(PolarError::InvalidInput(format!(
                    "{mname}: expected one .cnmt"
                )));
            }
            let cbytes = self.read_at(
                coff,
                usize::try_from(csize)
                    .map_err(|_| PolarError::InvalidInput(format!("{cname}: cnmt too large")))?,
            )?;
            let rec = cnmt::parse(&cbytes, cname)?;
            if rec.kind != APPLICATION && rec.kind != ADDON {
                let kind_str = cnmt::type_name(rec.kind)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{:#x}", rec.kind));
                return Err(PolarError::InvalidInput(format!(
                    "{cname}: a {kind_str} record; only a game snapshot or a DLC is read (a patch or delta needs the console's own formats)"
                )));
            }

            let mut files = BTreeMap::<String, (u64, u64)>::new();
            let exs = usize::from(read_u16_le(&cbytes, 0x0E)?);
            let cc = usize::from(read_u16_le(&cbytes, 0x10)?);

            for i in 0..cc {
                let at = 0x20 + exs + 0x38 * i;
                let chash = &cbytes[at..at + 32];
                let cid = &cbytes[at + 32..at + 48];
                let csz = u64::from_le_bytes([
                    cbytes[at + 48],
                    cbytes[at + 49],
                    cbytes[at + 50],
                    cbytes[at + 51],
                    cbytes[at + 52],
                    0,
                    0,
                    0,
                ]);
                let ctyp = cbytes[at + 54];
                let nname = format!("{}.nca", hex_lower(cid));
                let Some(&(noff, nsize)) = self.entries.get(&nname) else {
                    return Err(PolarError::InvalidInput(format!(
                        "{cname}: content {nname} is missing or its size differs"
                    )));
                };
                if nsize != csz {
                    return Err(PolarError::InvalidInput(format!(
                        "{cname}: content {nname} is missing or its size differs"
                    )));
                }
                if !claimed.insert(nname.clone()) {
                    return Err(PolarError::InvalidInput(format!(
                        "{nname}: shared by two records"
                    )));
                }
                if verify {
                    let d = match digests.get(&nname) {
                        Some(&d) => d,
                        None => {
                            let d = self.sha256_range(noff, nsize)?;
                            digests.insert(nname.clone(), d);
                            d
                        }
                    };
                    if d.as_slice() != chash || &d[..16] != cid {
                        return Err(PolarError::InvalidInput(format!(
                            "{nname}: its content does not match its name and record"
                        )));
                    }
                }

                let ParsedNca {
                    ctype: nctype,
                    tid: ntid,
                    secs: nsecs,
                } = self.parse_nca(noff, nsize, &nname)?;
                if ntid != tid {
                    return Err(PolarError::InvalidInput(format!(
                        "{nname}: program ID {ntid:016X}, the record's is {tid:016X}"
                    )));
                }

                if rec.kind == APPLICATION && ctyp == 1 {
                    if nctype != 0 {
                        return Err(PolarError::InvalidInput(format!(
                            "{nname}: record says Program, the NCA says type {nctype}"
                        )));
                    }
                    let pfs: Vec<_> = nsecs.iter().copied().filter(|s| s.0 == 1).collect();
                    let rom: Vec<_> = nsecs.iter().copied().filter(|s| s.0 == 0).collect();
                    if pfs.len() != 1 || rom.len() != 1 {
                        return Err(PolarError::InvalidInput(format!(
                            "{nname}: expected one ExeFS and one RomFS section"
                        )));
                    }
                    merge_prefixed(
                        &mut files,
                        "exefs",
                        self.parse_pfs0(pfs[0].1, pfs[0].2, &nname)?,
                    )?;
                    merge_prefixed(
                        &mut files,
                        "romfs",
                        self.parse_romfs(rom[0].1, rom[0].2, &nname)?,
                    )?;
                } else if rec.kind == APPLICATION && ctyp == 3 {
                    if nctype != 2 || nsecs.len() != 1 || nsecs[0].0 != 0 {
                        return Err(PolarError::InvalidInput(format!(
                            "{nname}: not a control NCA"
                        )));
                    }
                    merge_prefixed(
                        &mut files,
                        "control",
                        self.parse_romfs(nsecs[0].1, nsecs[0].2, &nname)?,
                    )?;
                } else if rec.kind == ADDON && ctyp == 2 {
                    if nctype != 4 || nsecs.len() != 1 || nsecs[0].0 != 0 {
                        return Err(PolarError::InvalidInput(format!("{nname}: not a data NCA")));
                    }
                    merge_prefixed(
                        &mut files,
                        "romfs",
                        self.parse_romfs(nsecs[0].1, nsecs[0].2, &nname)?,
                    )?;
                } else {
                    let ctyp_name = cnmt::content_type_name(ctyp)
                        .map(str::to_owned)
                        .unwrap_or_else(|| ctyp.to_string());
                    let rtyp_name = cnmt::type_name(rec.kind).unwrap_or("Unknown");
                    return Err(PolarError::InvalidInput(format!(
                        "{nname}: content type {ctyp_name} of a {rtyp_name} is not read"
                    )));
                }
            }

            if rec.kind == APPLICATION {
                if !files.contains_key("exefs/main")
                    || !files.contains_key("exefs/main.npdm")
                    || !files.keys().any(|p| p.starts_with("romfs/"))
                {
                    return Err(PolarError::InvalidInput(format!(
                        "{cname}: not a complete game snapshot (exefs/main, main.npdm and a RomFS)"
                    )));
                }
            } else if !files.keys().any(|p| p.starts_with("romfs/")) {
                return Err(PolarError::InvalidInput(format!(
                    "{cname}: a DLC with no RomFS"
                )));
            }

            pkgs.push(Package {
                kind: rec.kind,
                id: rec.id,
                version: rec.version,
                files,
                cnmt_name: cname.clone(),
                cnmt: cbytes,
            });
        }

        if claimed.len() != self.entries.len() {
            let unclaimed: Vec<&str> = self
                .entries
                .keys()
                .filter(|k| !claimed.contains(*k))
                .map(String::as_str)
                .collect();
            return Err(PolarError::InvalidInput(format!(
                "{}: NCAs that no record names ({}); refusing to drop them",
                self.short_name(),
                unclaimed.join(", ")
            )));
        }

        Ok(pkgs)
    }
}

fn merge_prefixed(
    dest: &mut BTreeMap<String, (u64, u64)>,
    prefix: &str,
    tree: BTreeMap<String, (u64, u64)>,
) -> Result<()> {
    for (p, v) in tree {
        let key = format!("{prefix}/{p}");
        if dest.contains_key(&key) {
            return Err(PolarError::InvalidInput(format!("{key} twice")));
        }
        dest.insert(key, v);
    }
    Ok(())
}

fn is_valid_nca_name(name: &str) -> bool {
    let stem = if let Some(s) = name.strip_suffix(".cnmt.nca") {
        s
    } else if let Some(s) = name.strip_suffix(".nca") {
        s
    } else {
        return false;
    };
    stem.len() == 32 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

enum TreeNode {
    Dir(BTreeMap<String, TreeNode>),
    File((u64, u64)),
}

#[derive(Clone, Copy)]
enum KidRef {
    Dir(u32),
    File(u32),
}

struct DirRec {
    name_off: u32,
    name_len: u32,
    first_kid: u32,
    kid_count: u32,
}

struct FileRec {
    name_off: u32,
    name_len: u32,
    off: u64,
    size: u64,
}

/// Build a synthetic NUP TOC (`TOC\x01`) over plaintext NSP packages so `nup.rs`
/// can read `.nsp` files in place identically to `.nup` files.
pub fn nup_toc(packages: &[Package]) -> (Vec<u8>, Vec<NupPackageSummary>) {
    let mut pool = Vec::<u8>::new();
    let mut names = BTreeMap::<Vec<u8>, u32>::new();
    let mut dirs = Vec::<DirRec>::new();
    let mut files = Vec::<FileRec>::new();
    let mut kids = Vec::<KidRef>::new();
    let mut roots = Vec::<u32>::with_capacity(packages.len());
    let mut recs = Vec::<NupPackageSummary>::with_capacity(packages.len());

    fn intern(pool: &mut Vec<u8>, names: &mut BTreeMap<Vec<u8>, u32>, label: &str) -> (u32, u32) {
        let b = label.as_bytes();
        let off = match names.get(b) {
            Some(&existing) => existing,
            None => {
                let pos = pool.len() as u32;
                pool.extend_from_slice(b);
                names.insert(b.to_vec(), pos);
                pos
            }
        };
        (off, b.len() as u32)
    }

    fn visit(
        label: &str,
        node: &BTreeMap<String, TreeNode>,
        pool: &mut Vec<u8>,
        names: &mut BTreeMap<Vec<u8>, u32>,
        dirs: &mut Vec<DirRec>,
        files: &mut Vec<FileRec>,
        kids: &mut Vec<KidRef>,
    ) -> u32 {
        let d = dirs.len() as u32;
        dirs.push(DirRec {
            name_off: 0,
            name_len: 0,
            first_kid: 0,
            kid_count: 0,
        });
        let first = kids.len() as u32;
        let count = node.len() as u32;
        kids.resize(kids.len() + node.len(), KidRef::Dir(0));
        for (i, (child_name, child_node)) in node.iter().enumerate() {
            let kid_slot = first as usize + i;
            match child_node {
                TreeNode::Dir(sub) => {
                    let sub_idx = visit(child_name, sub, pool, names, dirs, files, kids);
                    kids[kid_slot] = KidRef::Dir(sub_idx);
                }
                TreeNode::File((off, size)) => {
                    let (no, nl) = intern(pool, names, child_name);
                    let fidx = files.len() as u32;
                    files.push(FileRec {
                        name_off: no,
                        name_len: nl,
                        off: *off,
                        size: *size,
                    });
                    kids[kid_slot] = KidRef::File(fidx);
                }
            }
        }
        let (no, nl) = intern(pool, names, label);
        dirs[d as usize] = DirRec {
            name_off: no,
            name_len: nl,
            first_kid: first,
            kid_count: count,
        };
        d
    }

    for p in packages {
        let mut root_map = BTreeMap::<String, TreeNode>::new();
        'path_loop: for (path, &ext) in &p.files {
            let parts: Vec<&str> = path.split('/').collect();
            let mut cur = &mut root_map;
            for &part in &parts[..parts.len().saturating_sub(1)] {
                match { cur }
                    .entry(part.to_owned())
                    .or_insert_with(|| TreeNode::Dir(BTreeMap::new()))
                {
                    TreeNode::Dir(sub) => cur = sub,
                    TreeNode::File(_) => continue 'path_loop,
                }
            }
            if let Some(&last) = parts.last() {
                cur.insert(last.to_owned(), TreeNode::File(ext));
            }
        }
        roots.push(visit(
            "", &root_map, &mut pool, &mut names, &mut dirs, &mut files, &mut kids,
        ));
    }

    let mut exefs_idx = vec![NONE; packages.len()];
    let mut romfs_idx = vec![NONE; packages.len()];
    for (i, &r) in roots.iter().enumerate() {
        let dr = &dirs[r as usize];
        let start = dr.first_kid as usize;
        let end = start + dr.kid_count as usize;
        for &kid in &kids[start..end] {
            if let KidRef::Dir(n) = kid {
                let child = &dirs[n as usize];
                let name =
                    &pool[child.name_off as usize..(child.name_off + child.name_len) as usize];
                if name == b"exefs" {
                    exefs_idx[i] = n;
                } else if name == b"romfs" {
                    romfs_idx[i] = n;
                }
            }
        }
    }

    let np = packages.len();
    let nd = dirs.len();
    let nf = files.len();
    let o_dir = 0x30 + 0x40 * np;
    let o_file = o_dir + 0x18 * nd;
    let o_kids = o_file + 0x50 * nf;
    let o_pool = o_kids + 4 * kids.len();
    let mut toc = vec![0u8; o_pool + pool.len()];

    toc[0..4].copy_from_slice(b"TOC\x01");
    toc[4..8].copy_from_slice(&(np as u32).to_le_bytes());
    toc[8..16].copy_from_slice(&(nd as u64).to_le_bytes());
    toc[16..24].copy_from_slice(&(nf as u64).to_le_bytes());
    toc[24..32].copy_from_slice(&(o_pool as u64).to_le_bytes());
    toc[32..40].copy_from_slice(&(pool.len() as u64).to_le_bytes());

    for (i, p) in packages.iter().enumerate() {
        let (kind, flags) = if p.kind == ADDON {
            (2u8, 0u8)
        } else if p.version == 0 {
            (0u8, 0u8)
        } else {
            (1u8, 1u8)
        };
        let o = 0x30 + 0x40 * i;
        toc[o..o + 8].copy_from_slice(&p.id.to_le_bytes());
        toc[o + 8..o + 12].copy_from_slice(&roots[i].to_le_bytes());
        toc[o + 12..o + 16].copy_from_slice(&exefs_idx[i].to_le_bytes());
        toc[o + 16..o + 20].copy_from_slice(&romfs_idx[i].to_le_bytes());
        toc[o + 20..o + 24].copy_from_slice(&p.version.to_le_bytes());
        toc[o + 24] = kind;
        toc[o + 25] = flags;
        recs.push(NupPackageSummary {
            kind,
            title_id: p.id,
            version: p.version,
            flags,
        });
    }

    for (i, d) in dirs.iter().enumerate() {
        let o = o_dir + 0x18 * i;
        toc[o..o + 4].copy_from_slice(&d.name_off.to_le_bytes());
        toc[o + 4..o + 8].copy_from_slice(&d.name_len.to_le_bytes());
        toc[o + 8..o + 12].copy_from_slice(&d.first_kid.to_le_bytes());
        toc[o + 12..o + 16].copy_from_slice(&d.kid_count.to_le_bytes());
    }

    for (i, f) in files.iter().enumerate() {
        let o = o_file + 0x50 * i;
        toc[o..o + 4].copy_from_slice(&f.name_off.to_le_bytes());
        toc[o + 4..o + 8].copy_from_slice(&f.name_len.to_le_bytes());
        toc[o + 8..o + 16].copy_from_slice(&f.size.to_le_bytes());
        let stored_off = if f.size > 0 { f.off } else { 0 };
        toc[o + 16..o + 24].copy_from_slice(&stored_off.to_le_bytes());
        toc[o + 24..o + 32].copy_from_slice(&f.size.to_le_bytes());
    }

    for (i, &k) in kids.iter().enumerate() {
        let val = match k {
            KidRef::Dir(idx) => idx,
            KidRef::File(idx) => (nd as u32) + idx,
        };
        let o = o_kids + 4 * i;
        toc[o..o + 4].copy_from_slice(&val.to_le_bytes());
    }

    toc[o_pool..].copy_from_slice(&pool);
    (toc, recs)
}

/// Non-owning POSIX `pread` helper that loops until `buf` is filled or EOF.
pub(crate) fn pread_exact(fd: RawFd, buf: &mut [u8], mut off: u64, label: &str) -> Result<()> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let slice = &mut buf[filled..];
        let to_read = slice.len().min(1 << 30);
        let off_i64 = libc::off_t::try_from(off)
            .map_err(|_| PolarError::InvalidInput(format!("{label}: offset overflow")))?;
        // SAFETY: `slice.as_mut_ptr()` is valid for `to_read` bytes; `pread` does not modify fd offset.
        let n = unsafe { libc::pread(fd, slice.as_mut_ptr().cast(), to_read, off_i64) };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(PolarError::io(format!("reading {label}"), err));
        }
        if n == 0 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: the file is shorter than its headers say"
            )));
        }
        let got = usize::try_from(n).unwrap_or(0);
        filled += got;
        off += got as u64;
    }
    Ok(())
}

fn read_u16_le(b: &[u8], off: usize) -> Result<u16> {
    let s = b
        .get(off..off + 2)
        .ok_or_else(|| PolarError::InvalidInput("truncated u16 in NSP".to_owned()))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Result<u32> {
    let s = b
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput("truncated u32 in NSP".to_owned()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(b: &[u8], off: usize) -> Result<u64> {
    let s = b
        .get(off..off + 8)
        .ok_or_else(|| PolarError::InvalidInput("truncated u64 in NSP".to_owned()))?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    fn build_pfs0(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut strings = Vec::new();
        let mut name_offs = Vec::new();
        for (name, _) in entries {
            name_offs.push(strings.len() as u32);
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"PFS0");
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        let mut off = 0u64;
        for (i, (_, data)) in entries.iter().enumerate() {
            out.extend_from_slice(&off.to_le_bytes());
            out.extend_from_slice(&(data.len() as u64).to_le_bytes());
            out.extend_from_slice(&name_offs[i].to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            off += data.len() as u64;
        }
        out.extend_from_slice(&strings);
        for (_, data) in entries {
            out.extend_from_slice(data);
        }
        out
    }

    fn build_romfs_single(filename: &str, data: &[u8]) -> Vec<u8> {
        // Minimal valid RomFS with root dir (0x18 bytes) + 1 file entry + data.
        let mut dirs = vec![0u8; 0x18];
        dirs[0..4].copy_from_slice(&0u32.to_le_bytes()); // parent
        dirs[4..8].copy_from_slice(&NONE.to_le_bytes()); // sibling
        dirs[8..12].copy_from_slice(&NONE.to_le_bytes()); // child
        dirs[12..16].copy_from_slice(&0u32.to_le_bytes()); // first file at 0
        dirs[16..20].copy_from_slice(&NONE.to_le_bytes()); // hash
        dirs[20..24].copy_from_slice(&0u32.to_le_bytes()); // name len 0

        let mut files = vec![0u8; 0x20 + filename.len()];
        files[0..4].copy_from_slice(&0u32.to_le_bytes()); // parent
        files[4..8].copy_from_slice(&NONE.to_le_bytes()); // next
        files[8..16].copy_from_slice(&0u64.to_le_bytes()); // data offset
        files[16..24].copy_from_slice(&(data.len() as u64).to_le_bytes()); // size
        files[24..28].copy_from_slice(&NONE.to_le_bytes());
        files[28..32].copy_from_slice(&(filename.len() as u32).to_le_bytes());
        files[0x20..].copy_from_slice(filename.as_bytes());

        let dt = 0x50u64;
        let ds = dirs.len() as u64;
        let ft = dt + ds;
        let fs_len = files.len() as u64;
        let data_off = ft + fs_len;

        let mut out = vec![0u8; 0x50];
        out[0..8].copy_from_slice(&0x50u64.to_le_bytes());
        out[24..32].copy_from_slice(&dt.to_le_bytes());
        out[32..40].copy_from_slice(&ds.to_le_bytes());
        out[56..64].copy_from_slice(&ft.to_le_bytes());
        out[64..72].copy_from_slice(&fs_len.to_le_bytes());
        out[72..80].copy_from_slice(&data_off.to_le_bytes());
        out.extend_from_slice(&dirs);
        out.extend_from_slice(&files);
        out.extend_from_slice(data);
        out
    }

    fn build_nca(ctype: u8, tid: u64, sections: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut nca = vec![0u8; 0xC00];
        nca[0x200..0x204].copy_from_slice(b"NCA3");
        nca[0x205] = ctype;
        nca[0x210..0x218].copy_from_slice(&tid.to_le_bytes());
        let mut next_sector = 6u32; // 0xC00 / 512
        for (i, (fs_type, data)) in sections.iter().enumerate() {
            let sectors = ((data.len() as u64).div_ceil(512).max(1)) as u32;
            let end_sector = next_sector + sectors;
            nca[0x240 + 16 * i..0x240 + 16 * i + 4].copy_from_slice(&next_sector.to_le_bytes());
            nca[0x240 + 16 * i + 4..0x240 + 16 * i + 8].copy_from_slice(&end_sector.to_le_bytes());

            let fh_off = 0x400 + 0x200 * i;
            nca[fh_off + 2] = *fs_type;
            nca[fh_off + 4] = 1; // plaintext
            if *fs_type == 1 {
                nca[fh_off + 3] = 2; // PFS0
                nca[fh_off + 0x40..fh_off + 0x48].copy_from_slice(&0u64.to_le_bytes());
                nca[fh_off + 0x48..fh_off + 0x50]
                    .copy_from_slice(&(data.len() as u64).to_le_bytes());
            } else {
                nca[fh_off + 3] = 3; // IVFC RomFS
                nca[fh_off + 8..fh_off + 12].copy_from_slice(b"IVFC");
                nca[fh_off + 0x14..fh_off + 0x18].copy_from_slice(&3u32.to_le_bytes()); // 2 levels
                let lvl = fh_off + 0x18 + 24;
                nca[lvl..lvl + 8].copy_from_slice(&0u64.to_le_bytes());
                nca[lvl + 8..lvl + 16].copy_from_slice(&(data.len() as u64).to_le_bytes());
            }
            nca.extend_from_slice(data);
            let pad = (sectors as usize * 512) - data.len();
            nca.extend(std::iter::repeat_n(0u8, pad));
            next_sector = end_sector;
        }
        nca
    }

    #[test]
    fn parses_synthetic_plaintext_nsp_and_builds_nup_toc() {
        let tid = 0x0100_0000_0001_0000u64;
        let exefs = build_pfs0(&[("main", b"MAINBYTES"), ("main.npdm", b"META")]);
        let romfs = build_romfs_single("hello.txt", b"world");
        let prog_nca = build_nca(0, tid, &[(1, exefs), (0, romfs)]);
        let prog_sha: [u8; 32] = Sha256::digest(&prog_nca).into();
        let prog_name = format!("{}.nca", hex_lower(&prog_sha[..16]));

        // Build CNMT describing Application + Program NCA
        let mut cnmt_bytes = vec![0u8; 0x20 + 0x10 + 0x38 + 0x20];
        cnmt_bytes[0..8].copy_from_slice(&tid.to_le_bytes());
        cnmt_bytes[8..12].copy_from_slice(&65536u32.to_le_bytes());
        cnmt_bytes[12] = APPLICATION;
        cnmt_bytes[14..16].copy_from_slice(&0x10u16.to_le_bytes());
        cnmt_bytes[16..18].copy_from_slice(&1u16.to_le_bytes());
        let ent = 0x30;
        cnmt_bytes[ent..ent + 32].copy_from_slice(&prog_sha);
        cnmt_bytes[ent + 32..ent + 48].copy_from_slice(&prog_sha[..16]);
        let sz = (prog_nca.len() as u64).to_le_bytes();
        cnmt_bytes[ent + 48..ent + 53].copy_from_slice(&sz[..5]);
        cnmt_bytes[ent + 54] = 1; // Program

        let meta_pfs = build_pfs0(&[("Application_0100000000010000.cnmt", &cnmt_bytes)]);
        let meta_nca = build_nca(1, tid, &[(1, meta_pfs)]);
        let meta_sha: [u8; 32] = Sha256::digest(&meta_nca).into();
        let meta_name = format!("{}.cnmt.nca", hex_lower(&meta_sha[..16]));

        let nsp_bytes = build_pfs0(&[(&meta_name, &meta_nca), (&prog_name, &prog_nca)]);
        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(&nsp_bytes).unwrap();
        tmp.flush().unwrap();

        let nsp = Nsp::open(tmp.path(), true).unwrap();
        assert_eq!(nsp.packages.len(), 1);
        let pkg = &nsp.packages[0];
        assert_eq!(pkg.id, tid);
        assert_eq!(pkg.version, 65536);
        let &(off, len) = pkg.files.get("romfs/hello.txt").unwrap();
        assert_eq!(nsp.read_at(off, len as usize).unwrap(), b"world");

        let (toc, recs) = nup_toc(&nsp.packages);
        assert_eq!(&toc[..4], b"TOC\x01");
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].kind, 1); // standalone update
        assert_eq!(recs[0].flags, 1);
    }
}
