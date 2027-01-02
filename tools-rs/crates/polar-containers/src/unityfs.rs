//! UnityFS asset bundle & serialized file reader for shaders and TextAssets
//! (port of `dm/gfx/tools/unityfs.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::sync::{Arc, OnceLock};

use memchr::memmem;
use polar_core::{PolarError, Result};

pub const CLASS_SHADER: i32 = 48;
pub const CLASS_TEXT_ASSET: i32 = 49;
pub const CLASS_COMPUTE_SHADER: i32 = 72;

/// Marker prefix for `NoTree` errors so callers can defer tree-less serialized files to pass 2.
pub const NO_TREE_PREFIX: &str = "NO_TREE:";

pub fn is_no_tree_error(err: &PolarError) -> bool {
    matches!(err, PolarError::InvalidInput(msg) if msg.starts_with(NO_TREE_PREFIX))
}

fn lz4_decomp(raw: &[u8], size: usize) -> Result<Vec<u8>> {
    lz4_flex::block::decompress(raw, size)
        .map_err(|e| PolarError::InvalidInput(format!("UnityFS LZ4 decompress failed: {e}")))
}

fn decomp(raw: &[u8], size: usize, kind: u32) -> Result<Vec<u8>> {
    match kind {
        0 => Ok(raw.to_vec()),
        1 => {
            if raw.len() < 5 {
                return Err(PolarError::InvalidInput(
                    "UnityFS LZMA block truncated".to_owned(),
                ));
            }
            // Prepend standard 13-byte LZMA-Alone header (5 props + 8-byte uncompressed size).
            let mut framed = Vec::with_capacity(13 + raw.len() - 5);
            framed.extend_from_slice(&raw[..5]);
            framed.extend_from_slice(&(size as u64).to_le_bytes());
            framed.extend_from_slice(&raw[5..]);
            let mut out = Vec::with_capacity(size);
            lzma_rs::lzma_decompress(&mut Cursor::new(&framed), &mut out).map_err(|e| {
                PolarError::InvalidInput(format!("UnityFS LZMA decompress failed: {e}"))
            })?;
            out.truncate(size);
            Ok(out)
        }
        2 | 3 => lz4_decomp(raw, size),
        _ => Err(PolarError::InvalidInput(format!(
            "UnityFS: unknown compression {kind}"
        ))),
    }
}

fn cstr(d: &[u8], p: usize) -> Result<(String, usize)> {
    let rel = memchr::memchr(
        0,
        d.get(p..).ok_or_else(|| {
            PolarError::InvalidInput("UnityFS cstr offset out of bounds".to_owned())
        })?,
    )
    .ok_or_else(|| PolarError::InvalidInput("UnityFS unterminated string".to_owned()))?;
    let s = String::from_utf8_lossy(&d[p..p + rel]).into_owned();
    Ok((s, p + rel + 1))
}

fn be_u16(d: &[u8], o: usize) -> Result<u16> {
    let s = d
        .get(o..o + 2)
        .ok_or_else(|| PolarError::InvalidInput("UnityFS truncated u16".to_owned()))?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

fn be_u32(d: &[u8], o: usize) -> Result<u32> {
    let s = d
        .get(o..o + 4)
        .ok_or_else(|| PolarError::InvalidInput("UnityFS truncated u32".to_owned()))?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be_i32(d: &[u8], o: usize) -> Result<i32> {
    Ok(be_u32(d, o)? as i32)
}

fn be_i64(d: &[u8], o: usize) -> Result<i64> {
    let s = d
        .get(o..o + 8)
        .ok_or_else(|| PolarError::InvalidInput("UnityFS truncated i64".to_owned()))?;
    Ok(i64::from_be_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

/// Extract files `(path, bytes)` from a UnityFS bundle; `skip_ress` skips `.resS`/`.resource` nodes.
pub fn bundle_files(d: &[u8], skip_ress: bool) -> Result<Vec<(String, Vec<u8>)>> {
    if d.len() < 16 || &d[..8] != b"UnityFS\0" {
        return Err(PolarError::InvalidInput("not UnityFS".to_owned()));
    }
    let fmt = be_u32(d, 8)?;
    let (_, p) = cstr(d, 12)?;
    let (_, mut p) = cstr(d, p)?;
    let _size = be_i64(d, p)?;
    let csz = be_u32(d, p + 8)? as usize;
    let usz = be_u32(d, p + 12)? as usize;
    let flags = be_u32(d, p + 16)?;
    p += 20;
    if fmt >= 7 {
        p = (p + 15) & !15;
    }
    let info_raw = if (flags & 0x80) != 0 {
        let start = d.len().checked_sub(csz).ok_or_else(|| {
            PolarError::InvalidInput("UnityFS block info size exceeds bundle".to_owned())
        })?;
        &d[start..]
    } else {
        let slice = d.get(p..p + csz).ok_or_else(|| {
            PolarError::InvalidInput("UnityFS block info out of bounds".to_owned())
        })?;
        p += csz;
        slice
    };
    let info = decomp(info_raw, usz, flags & 0x3f)?;
    let mut q = 16usize;
    let nb = be_i32(&info, q)? as usize;
    q += 4;
    if (flags & 0x200) != 0 {
        p = (p + 15) & !15;
    }
    let mut blocks = Vec::with_capacity(nb);
    let mut uoff = 0usize;
    let mut coff = p;
    for _ in 0..nb {
        let u = be_u32(&info, q)? as usize;
        let c = be_u32(&info, q + 4)? as usize;
        let f = u32::from(be_u16(&info, q + 8)?) & 0x3f;
        q += 10;
        blocks.push((uoff, u, coff, c, f));
        uoff = uoff.checked_add(u).ok_or_else(|| {
            PolarError::InvalidInput("UnityFS uncompressed offset overflow".to_owned())
        })?;
        coff = coff.checked_add(c).ok_or_else(|| {
            PolarError::InvalidInput("UnityFS compressed offset overflow".to_owned())
        })?;
    }
    let nn = be_i32(&info, q)? as usize;
    q += 4;
    let mut nodes = Vec::new();
    for _ in 0..nn {
        let off = be_i64(&info, q)?;
        let sz = be_i64(&info, q + 8)?;
        let _f = be_u32(&info, q + 16)?;
        q += 20;
        let (name, next_q) = cstr(&info, q)?;
        q = next_q;
        let lower = name.to_ascii_lowercase();
        if skip_ress && (lower.ends_with(".ress") || lower.ends_with(".resource")) {
            continue;
        }
        nodes.push((off as usize, sz as usize, name));
    }
    if nodes.is_empty() {
        return Ok(Vec::new());
    }
    if !skip_ress {
        let mut out = Vec::with_capacity(uoff);
        for &(_, u, cp, c, f) in &blocks {
            let slice = d.get(cp..cp + c).ok_or_else(|| {
                PolarError::InvalidInput("UnityFS data block out of bounds".to_owned())
            })?;
            out.extend_from_slice(&decomp(slice, u, f)?);
        }
        let mut res = Vec::with_capacity(nodes.len());
        for (off, sz, name) in nodes {
            let slice = out.get(off..off + sz).ok_or_else(|| {
                PolarError::InvalidInput(format!("UnityFS node {name} out of bounds"))
            })?;
            res.push((name, slice.to_vec()));
        }
        return Ok(res);
    }

    let b_ends: Vec<usize> = blocks.iter().map(|&(bu, u, _, _, _)| bu + u).collect();
    let mut last_bi: Option<usize> = None;
    let mut last_data: Vec<u8> = Vec::new();
    let mut res = Vec::with_capacity(nodes.len());
    for (off, sz, name) in nodes {
        if sz == 0 {
            res.push((name, Vec::new()));
            continue;
        }
        let end = off + sz;
        let mut bi = b_ends.partition_point(|&be| be <= off);
        if bi < blocks.len() && blocks[bi].0 <= off && b_ends[bi] >= end {
            let (bu, u, cp, c, f) = blocks[bi];
            if last_bi != Some(bi) {
                let slice = d.get(cp..cp + c).ok_or_else(|| {
                    PolarError::InvalidInput("UnityFS data block out of bounds".to_owned())
                })?;
                last_data = decomp(slice, u, f)?;
                last_bi = Some(bi);
            }
            let s = off - bu;
            let slice = last_data.get(s..s + sz).ok_or_else(|| {
                PolarError::InvalidInput(format!("UnityFS node {name} out of block bounds"))
            })?;
            res.push((name, slice.to_vec()));
            continue;
        }
        let mut buf = vec![0u8; sz];
        let mut pos = off;
        while pos < end && bi < blocks.len() {
            let (bu, u, cp, c, f) = blocks[bi];
            let bend = bu + u;
            if bend <= pos {
                bi += 1;
                continue;
            }
            if last_bi != Some(bi) {
                let slice = d.get(cp..cp + c).ok_or_else(|| {
                    PolarError::InvalidInput("UnityFS data block out of bounds".to_owned())
                })?;
                last_data = decomp(slice, u, f)?;
                last_bi = Some(bi);
            }
            let lo = pos.max(bu) - bu;
            let hi = end.min(bend) - bu;
            let dst_off = pos - off;
            buf[dst_off..dst_off + (hi - lo)].copy_from_slice(&last_data[lo..hi]);
            pos = bu + hi;
            bi += 1;
        }
        res.push((name, buf));
    }
    Ok(res)
}

/// Extract Unity's built-in common string table from a decompressed `main` NSO image.
pub fn common_strings(image: &[u8]) -> Result<BTreeMap<u32, String>> {
    let needle = b"AABB\0AnimationClip\0AnimationCurve\0";
    let a = memmem::find(image, needle).ok_or_else(|| {
        PolarError::InvalidInput(
            "no Unity common string table in main (AABB\\0AnimationClip...)".to_owned(),
        )
    })?;
    let mut tab = BTreeMap::new();
    let mut p = a;
    while p < image.len() {
        let Some(rel) = memchr::memchr(0, &image[p..]) else {
            break;
        };
        if rel == 0 {
            break;
        }
        let s = &image[p..p + rel];
        if !s.iter().all(|&ch| (0x20..0x7f).contains(&ch)) {
            break;
        }
        tab.insert((p - a) as u32, String::from_utf8_lossy(s).into_owned());
        p += rel + 1;
    }
    Ok(tab)
}

/// One node of a Unity serialized type tree.
#[derive(Debug, Clone)]
pub struct Node {
    pub ty: String,
    pub name: String,
    pub size: i32,
    pub flags: u32,
    pub kids: Vec<Node>,
}

/// Decoded Unity serialized value.
#[derive(Debug, Clone)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

impl Value {
    pub fn as_obj(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Self::Object(m) => Some(m),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_obj()?.get(key)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::Uint(v) => Some(v),
            Self::Int(v) if v >= 0 => Some(v as u64),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int(v) => Some(v),
            Self::Uint(v) => i64::try_from(v).ok(),
            _ => None,
        }
    }
}

struct Reader<'a> {
    d: &'a [u8],
    p: usize,
    le: bool,
}

impl<'a> Reader<'a> {
    fn new(d: &'a [u8], le: bool) -> Self {
        Self { d, p: 0, le }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .p
            .checked_add(n)
            .ok_or_else(|| PolarError::InvalidInput("Unity Reader offset overflow".to_owned()))?;
        let s = self
            .d
            .get(self.p..end)
            .ok_or_else(|| PolarError::InvalidInput("Unity Reader unexpected EOF".to_owned()))?;
        self.p = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(if self.le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(self.u16()? as i16)
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(if self.le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        Ok(if self.le {
            u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        } else {
            u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        })
    }

    fn i64(&mut self) -> Result<i64> {
        Ok(self.u64()? as i64)
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }

    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_bits(self.u64()?))
    }

    fn align(&mut self) {
        self.p = (self.p + 3) & !3;
    }
}

fn read_prim(r: &mut Reader<'_>, ty: &str) -> Result<Option<Value>> {
    let v = match ty {
        "SInt8" => Value::Int(i64::from(r.i8()?)),
        "UInt8" | "char" => Value::Uint(u64::from(r.u8()?)),
        "bool" => Value::Bool(r.bool()?),
        "SInt16" | "short" => Value::Int(i64::from(r.i16()?)),
        "UInt16" | "unsigned short" => Value::Uint(u64::from(r.u16()?)),
        "SInt32" | "int" | "Type*" => Value::Int(i64::from(r.i32()?)),
        "UInt32" | "unsigned int" => Value::Uint(u64::from(r.u32()?)),
        "SInt64" | "long long" => Value::Int(r.i64()?),
        "UInt64" | "unsigned long long" | "FileSize" => Value::Uint(r.u64()?),
        "float" => Value::Float(f64::from(r.f32()?)),
        "double" => Value::Float(r.f64()?),
        _ => return Ok(None),
    };
    Ok(Some(v))
}

fn prim_size(ty: &str) -> Option<i32> {
    match ty {
        "SInt8" | "UInt8" | "char" | "bool" => Some(1),
        "SInt16" | "short" | "UInt16" | "unsigned short" => Some(2),
        "SInt32" | "int" | "UInt32" | "unsigned int" | "Type*" | "float" => Some(4),
        "SInt64" | "long long" | "UInt64" | "unsigned long long" | "FileSize" | "double" => Some(8),
        _ => None,
    }
}

fn read_node(r: &mut Reader<'_>, n: &Node) -> Result<Value> {
    let val = if n.kids.is_empty() && prim_size(&n.ty).is_some() {
        read_prim(r, &n.ty)?
            .ok_or_else(|| PolarError::InvalidInput(format!("unknown primitive {}", n.ty)))?
    } else if n.ty == "string" {
        let ln = r.i32()?;
        if ln < 0 {
            return Err(PolarError::InvalidInput(
                "Unity negative string length".to_owned(),
            ));
        }
        let raw = r.take(ln as usize)?;
        let v = match std::str::from_utf8(raw) {
            Ok(s) => Value::String(s.to_owned()),
            Err(_) => Value::Bytes(raw.to_vec()),
        };
        if n.kids.first().is_some_and(|k| (k.flags & 0x4000) != 0) {
            r.align();
        }
        v
    } else if n.kids.first().is_some_and(|k| k.ty == "Array") {
        let arr = &n.kids[0];
        let cnt = r.i32()?;
        if cnt < 0 {
            return Err(PolarError::InvalidInput(
                "Unity negative array count".to_owned(),
            ));
        }
        let cnt = cnt as usize;
        let el = arr.kids.get(1).ok_or_else(|| {
            PolarError::InvalidInput("Unity Array node missing element".to_owned())
        })?;
        let v = if el.kids.is_empty() && matches!(el.ty.as_str(), "UInt8" | "char" | "SInt8") {
            Value::Bytes(r.take(cnt)?.to_vec())
        } else {
            let mut items = Vec::with_capacity(cnt.min(65536));
            for _ in 0..cnt {
                items.push(read_node(r, el)?);
            }
            Value::Array(items)
        };
        if (arr.flags & 0x4000) != 0 {
            r.align();
        }
        v
    } else if n.ty == "TypelessData" {
        let cnt = r.i32()?;
        if cnt < 0 {
            return Err(PolarError::InvalidInput(
                "Unity negative TypelessData length".to_owned(),
            ));
        }
        Value::Bytes(r.take(cnt as usize)?.to_vec())
    } else {
        let mut map = BTreeMap::new();
        for k in &n.kids {
            map.insert(k.name.clone(), read_node(r, k)?);
        }
        Value::Object(map)
    };
    if (n.flags & 0x4000) != 0 {
        r.align();
    }
    Ok(val)
}

fn hex16(s: &str) -> [u8; 16] {
    let mut out = [0u8; 16];
    let b = s.as_bytes();
    for i in 0..16 {
        let hi = hex_nibble(b[2 * i]);
        let lo = hex_nibble(b[2 * i + 1]);
        out[i] = (hi << 4) | lo;
    }
    out
}

fn hex_nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    }
}

fn shader_common() -> String {
    let hash_fields = (0..16)
        .map(|i| format!("UInt8 bytes[{i}]"))
        .collect::<Vec<_>>()
        .join("; ");
    let rt_fields = (0..8)
        .map(|i| format!("SerializedShaderRTBlendState rtBlend{i}"))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "SerializedTextureProperty: string m_DefaultName; int m_TexDim\n\
         SerializedProperty: string m_Name; string m_Description; vector<data:string> m_Attributes; int m_Type; unsigned int m_Flags; float m_DefValue[0]; float m_DefValue[1]; float m_DefValue[2]; float m_DefValue[3]; SerializedTextureProperty m_DefTexture\n\
         SerializedProperties: vector<data:SerializedProperty> m_Props\n\
         Hash128: {hash_fields}\n\
         SerializedShaderFloatValue: float val; string name\n\
         SerializedShaderRTBlendState: SerializedShaderFloatValue srcBlend; SerializedShaderFloatValue destBlend; SerializedShaderFloatValue srcBlendAlpha; SerializedShaderFloatValue destBlendAlpha; SerializedShaderFloatValue blendOp; SerializedShaderFloatValue blendOpAlpha; SerializedShaderFloatValue colMask\n\
         SerializedStencilOp: SerializedShaderFloatValue pass; SerializedShaderFloatValue fail; SerializedShaderFloatValue zFail; SerializedShaderFloatValue comp\n\
         SerializedShaderVectorValue: SerializedShaderFloatValue x; SerializedShaderFloatValue y; SerializedShaderFloatValue z; SerializedShaderFloatValue w; string name\n\
         SerializedTagMap: map<data:pair(string,string)>~ tags\n\
         SerializedShaderState: string m_Name; {rt_fields}; bool! rtSeparateBlend; SerializedShaderFloatValue zClip; SerializedShaderFloatValue zTest; SerializedShaderFloatValue zWrite; SerializedShaderFloatValue culling; SerializedShaderFloatValue conservative; SerializedShaderFloatValue offsetFactor; SerializedShaderFloatValue offsetUnits; SerializedShaderFloatValue alphaToMask; SerializedStencilOp stencilOp; SerializedStencilOp stencilOpFront; SerializedStencilOp stencilOpBack; SerializedShaderFloatValue stencilReadMask; SerializedShaderFloatValue stencilWriteMask; SerializedShaderFloatValue stencilRef; SerializedShaderFloatValue fogStart; SerializedShaderFloatValue fogEnd; SerializedShaderFloatValue fogDensity; SerializedShaderVectorValue fogColor; int fogMode; int gpuProgramID; SerializedTagMap m_Tags; int m_LOD; bool! lighting\n\
         ShaderBindChannel: SInt8 source; SInt8 target\n\
         ParserBindChannels: vector<data:ShaderBindChannel>! m_Channels; int m_SourceMap\n\
         VectorParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_Dim\n\
         MatrixParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_RowCount\n\
         TextureParameter: int m_NameIndex; int m_Index; int m_SamplerIndex; bool m_MultiSampled; SInt8! m_Dim\n\
         BufferBinding: int m_NameIndex; int m_Index; int m_ArraySize\n\
         StructParameter: int m_NameIndex; int m_Index; int m_ArraySize; int m_StructSize; vector<data:VectorParameter> m_VectorMembers; vector<data:MatrixParameter> m_MatrixMembers\n\
         ConstantBuffer: int m_NameIndex; vector<data:MatrixParameter> m_MatrixParams; vector<data:VectorParameter> m_VectorParams; vector<data:StructParameter> m_StructParams; int m_Size; bool! m_IsPartialCB\n\
         UAVParameter: int m_NameIndex; int m_Index; int m_OriginalIndex\n\
         SamplerParameter: unsigned int sampler; int bindPoint\n\
         SerializedProgramParameters: vector<data:VectorParameter> m_VectorParams; vector<data:MatrixParameter> m_MatrixParams; vector<data:TextureParameter> m_TextureParams; vector<data:BufferBinding> m_BufferParams; vector<data:ConstantBuffer> m_ConstantBuffers; vector<data:BufferBinding> m_ConstantBufferBindings; vector<data:UAVParameter> m_UAVParams; vector<data:SamplerParameter> m_Samplers\n"
    )
}

fn shader_2018_3() -> String {
    let rt_fields = (0..8)
        .map(|i| format!("SerializedShaderRTBlendState rtBlend{i}"))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "SerializedTextureProperty: string m_DefaultName; int m_TexDim\n\
         SerializedProperty: string m_Name; string m_Description; vector<data:string> m_Attributes; int m_Type; unsigned int m_Flags; float m_DefValue[0]; float m_DefValue[1]; float m_DefValue[2]; float m_DefValue[3]; SerializedTextureProperty m_DefTexture\n\
         SerializedProperties: vector<data:SerializedProperty> m_Props\n\
         SerializedShaderFloatValue: float val; string name\n\
         SerializedShaderRTBlendState: SerializedShaderFloatValue srcBlend; SerializedShaderFloatValue destBlend; SerializedShaderFloatValue srcBlendAlpha; SerializedShaderFloatValue destBlendAlpha; SerializedShaderFloatValue blendOp; SerializedShaderFloatValue blendOpAlpha; SerializedShaderFloatValue colMask\n\
         SerializedStencilOp: SerializedShaderFloatValue pass; SerializedShaderFloatValue fail; SerializedShaderFloatValue zFail; SerializedShaderFloatValue comp\n\
         SerializedShaderVectorValue: SerializedShaderFloatValue x; SerializedShaderFloatValue y; SerializedShaderFloatValue z; SerializedShaderFloatValue w; string name\n\
         SerializedTagMap: map<data:pair(string,string)>~ tags\n\
         SerializedShaderState: string m_Name; {rt_fields}; bool! rtSeparateBlend; SerializedShaderFloatValue zClip; SerializedShaderFloatValue zTest; SerializedShaderFloatValue zWrite; SerializedShaderFloatValue culling; SerializedShaderFloatValue offsetFactor; SerializedShaderFloatValue offsetUnits; SerializedShaderFloatValue alphaToMask; SerializedStencilOp stencilOp; SerializedStencilOp stencilOpFront; SerializedStencilOp stencilOpBack; SerializedShaderFloatValue stencilReadMask; SerializedShaderFloatValue stencilWriteMask; SerializedShaderFloatValue stencilRef; SerializedShaderFloatValue fogStart; SerializedShaderFloatValue fogEnd; SerializedShaderFloatValue fogDensity; SerializedShaderVectorValue fogColor; int fogMode; int gpuProgramID; SerializedTagMap m_Tags; int m_LOD; bool! lighting\n\
         ShaderBindChannel: SInt8 source; SInt8 target\n\
         ParserBindChannels: vector<data:ShaderBindChannel>! m_Channels; int m_SourceMap\n\
         VectorParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_Dim\n\
         MatrixParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_RowCount\n\
         TextureParameter: int m_NameIndex; int m_Index; int m_SamplerIndex; bool m_MultiSampled; SInt8! m_Dim\n\
         BufferBinding: int m_NameIndex; int m_Index\n\
         StructParameter: int m_NameIndex; int m_Index; int m_ArraySize; int m_StructSize; vector<data:VectorParameter> m_VectorMembers; vector<data:MatrixParameter> m_MatrixMembers\n\
         ConstantBuffer: int m_NameIndex; vector<data:MatrixParameter> m_MatrixParams; vector<data:VectorParameter> m_VectorParams; vector<data:StructParameter> m_StructParams; int m_Size\n\
         UAVParameter: int m_NameIndex; int m_Index; int m_OriginalIndex\n\
         SamplerParameter: unsigned int sampler; int bindPoint\n\
         SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16> m_KeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; vector<data:VectorParameter> m_VectorParams; vector<data:MatrixParameter> m_MatrixParams; vector<data:TextureParameter> m_TextureParams; vector<data:BufferBinding> m_BufferParams; vector<data:ConstantBuffer> m_ConstantBuffers; vector<data:BufferBinding> m_ConstantBufferBindings; vector<data:UAVParameter> m_UAVParams; vector<data:SamplerParameter> m_Samplers; int m_ShaderRequirements\n\
         SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms\n\
         SerializedPass: map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags\n\
         SerializedSubShader: vector<data:SerializedPass> m_Passes; SerializedTagMap m_Tags; int m_LOD\n\
         SerializedShaderDependency: string from; string to\n\
         SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; bool! m_DisableNoSubshadersMessage\n\
         PPtr<Shader>: int m_FileID; SInt64 m_PathID\n\
         PPtr<Texture>: int m_FileID; SInt64 m_PathID\n\
         Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int> platforms; vector<data:unsigned int> offsets; vector<data:unsigned int> compressedLengths; vector<data:unsigned int> decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>> m_Dependencies; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures; bool! m_ShaderIsBaked\n"
    )
}

fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    for ch in s.chars() {
        if matches!(ch, '<' | '(') {
            depth += 1;
        } else if matches!(ch, '>' | ')') {
            depth = depth.saturating_sub(1);
        }
        if ch == sep && depth == 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out
}

/// Build a type tree root `Node` from one of the built-in layout strings.
pub fn tree_from_layout(root: &str, layout: &str) -> Result<Node> {
    let mut structs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for line in layout.trim().lines() {
        let Some((name, body)) = line.split_once(": ") else {
            return Err(PolarError::InvalidInput(format!(
                "invalid type tree layout line: {line}"
            )));
        };
        let mut fields = Vec::new();
        for f in body.split("; ") {
            let Some((ft, fnm)) = f.rsplit_once(' ') else {
                return Err(PolarError::InvalidInput(format!(
                    "invalid type tree field: {f}"
                )));
            };
            fields.push((ft.to_owned(), fnm.to_owned()));
        }
        structs.insert(name.to_owned(), fields);
    }

    fn build_node(
        structs: &BTreeMap<String, Vec<(String, String)>>,
        mut t: &str,
        name: &str,
    ) -> Result<Node> {
        let mut flags = 0u32;
        if let Some(stripped) = t.strip_suffix('!') {
            t = stripped;
            flags = 0x4000;
        }
        let mut arr_align = 0x4000u32;
        if let Some(stripped) = t.strip_suffix('~') {
            t = stripped;
            arr_align = 0;
        }
        let make_array = |el: Node| Node {
            ty: "Array".to_owned(),
            name: "Array".to_owned(),
            size: -1,
            flags: arr_align,
            kids: vec![
                Node {
                    ty: "int".to_owned(),
                    name: "size".to_owned(),
                    size: 4,
                    flags: 0,
                    kids: Vec::new(),
                },
                el,
            ],
        };
        if t == "string" {
            return Ok(Node {
                ty: "string".to_owned(),
                name: name.to_owned(),
                size: -1,
                flags,
                kids: vec![make_array(Node {
                    ty: "char".to_owned(),
                    name: "data".to_owned(),
                    size: 1,
                    flags: 0,
                    kids: Vec::new(),
                })],
            });
        }
        if t.starts_with("vector<") || t.starts_with("map<") || t.starts_with("staticvector<") {
            let trimmed = t.strip_suffix('>').unwrap_or(t);
            let Some((kind, inner)) = trimmed.split_once('<') else {
                return Err(PolarError::InvalidInput(format!(
                    "invalid container type {t}"
                )));
            };
            let Some((el_name, el_type)) = inner.split_once(':') else {
                return Err(PolarError::InvalidInput(format!(
                    "invalid container element {inner}"
                )));
            };
            return Ok(Node {
                ty: kind.to_owned(),
                name: name.to_owned(),
                size: -1,
                flags,
                kids: vec![make_array(build_node(structs, el_type, el_name)?)],
            });
        }
        if let Some(inner) = t.strip_prefix("pair(").and_then(|s| s.strip_suffix(')')) {
            let parts = split_top(inner, ',');
            if parts.len() != 2 {
                return Err(PolarError::InvalidInput(format!("invalid pair type {t}")));
            }
            return Ok(Node {
                ty: "pair".to_owned(),
                name: name.to_owned(),
                size: -1,
                flags,
                kids: vec![
                    build_node(structs, &parts[0], "first")?,
                    build_node(structs, &parts[1], "second")?,
                ],
            });
        }
        if let Some(fields) = structs.get(t) {
            let mut kids = Vec::with_capacity(fields.len());
            for (ft, fnm) in fields {
                kids.push(build_node(structs, ft, fnm)?);
            }
            return Ok(Node {
                ty: t.to_owned(),
                name: name.to_owned(),
                size: -1,
                flags,
                kids,
            });
        }
        if let Some(sz) = prim_size(t) {
            return Ok(Node {
                ty: t.to_owned(),
                name: name.to_owned(),
                size: sz,
                flags,
                kids: Vec::new(),
            });
        }
        Err(PolarError::InvalidInput(format!(
            "type tree layout: unknown type {t}"
        )))
    }

    build_node(&structs, root, "Base")
}

/// Map from `(class_id, type_hash)` to a Unity type tree root node.
pub type TypeTreeMap = BTreeMap<(i32, [u8; 16]), Arc<Node>>;

/// Built-in stripped type trees indexed by `(class_id, type_hash)`.
pub fn known_trees() -> &'static TypeTreeMap {
    static TREES: OnceLock<TypeTreeMap> = OnceLock::new();
    TREES.get_or_init(|| {
        let common = shader_common();
        let sh_2022_3 = format!(
            "{common}SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16> m_KeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; SerializedProgramParameters m_Parameters; SInt64 m_ShaderRequirements\n\
             SerializedPlayerSubProgram: unsigned int m_BlobIndex; vector<data:UInt16> m_KeywordIndices; SInt64 m_ShaderRequirements; SInt8! m_GpuProgramType\n\
             SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; vector<data:vector<data:SerializedPlayerSubProgram>> m_PlayerSubPrograms; vector<data:vector<data:unsigned int>> m_ParameterBlobIndices; SerializedProgramParameters m_CommonParameters; vector<data:UInt16> m_SerializedKeywordStateMask\n\
             SerializedPass: vector<data:Hash128> m_EditorDataHash; vector<data:UInt8> m_Platforms; map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; SerializedProgram progRayTracing; bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags\n\
             SerializedSubShader: vector<data:SerializedPass> m_Passes; SerializedTagMap m_Tags; int m_LOD\n\
             SerializedShaderDependency: string from; string to\n\
             SerializedCustomEditorForRenderPipeline: string customEditorName; string renderPipelineType\n\
             SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; vector<data:string> m_KeywordNames; vector<data:UInt8> m_KeywordFlags; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; vector<data:SerializedCustomEditorForRenderPipeline> m_CustomEditorForRenderPipelines; bool! m_DisableNoSubshadersMessage\n\
             PPtr<Shader>: int m_FileID; SInt64 m_PathID\n\
             PPtr<Texture>: int m_FileID; SInt64 m_PathID\n\
             Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int> platforms; vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:unsigned int> stageCounts; vector<data:PPtr<Shader>> m_Dependencies; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures; bool! m_ShaderIsBaked\n"
        );
        let sh_6000_0 = format!(
            "{}GUID: unsigned int data[0]; unsigned int data[1]; unsigned int data[2]; unsigned int data[3]\n",
            sh_2022_3
                .replace("vector<data:Hash128> m_EditorDataHash; vector<data:UInt8> m_Platforms; ", "")
                .replace("bool! m_ShaderIsBaked\n", "bool! m_ShaderIsBaked; GUID m_AssetGUID\n")
        );
        let sh_6000_3 = sh_6000_0.replace(
            "GUID m_AssetGUID\n",
            "GUID m_AssetGUID; SInt64 m_AssetLocalIdentifierInFile\n",
        );
        let sh_2020_3 = format!(
            "{common}SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16> m_GlobalKeywordIndices; vector<data:UInt16> m_LocalKeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; SerializedProgramParameters m_Parameters; int m_ShaderRequirements\n\
             SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; SerializedProgramParameters m_CommonParameters\n\
             SerializedPass: vector<data:Hash128> m_EditorDataHash; vector<data:UInt8> m_Platforms; vector<data:UInt16> m_LocalKeywordMask; vector<data:UInt16> m_GlobalKeywordMask; map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; SerializedProgram progRayTracing; bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags\n\
             SerializedSubShader: vector<data:SerializedPass> m_Passes; SerializedTagMap m_Tags; int m_LOD\n\
             SerializedShaderDependency: string from; string to\n\
             SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; bool! m_DisableNoSubshadersMessage\n\
             PPtr<Shader>: int m_FileID; SInt64 m_PathID\n\
             PPtr<Texture>: int m_FileID; SInt64 m_PathID\n\
             Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int> platforms; vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>> m_Dependencies; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures; bool! m_ShaderIsBaked\n"
        );
        let sh_2021_2 = format!(
            "{common}SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16> m_KeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; SerializedProgramParameters m_Parameters; SInt64 m_ShaderRequirements\n\
             SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; SerializedProgramParameters m_CommonParameters\n\
             SerializedPass: vector<data:Hash128> m_EditorDataHash; vector<data:UInt8> m_Platforms; map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; SerializedProgram progRayTracing; bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags; vector<data:UInt16> m_SerializedKeywordStateMask\n\
             SerializedSubShader: vector<data:SerializedPass> m_Passes; SerializedTagMap m_Tags; int m_LOD\n\
             SerializedShaderDependency: string from; string to\n\
             SerializedCustomEditorForRenderPipeline: string customEditorName; string renderPipelineType\n\
             SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; vector<data:string> m_KeywordNames; vector<data:UInt8> m_KeywordFlags; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; vector<data:SerializedCustomEditorForRenderPipeline> m_CustomEditorForRenderPipelines; bool! m_DisableNoSubshadersMessage\n\
             PPtr<Shader>: int m_FileID; SInt64 m_PathID\n\
             PPtr<Texture>: int m_FileID; SInt64 m_PathID\n\
             Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int> platforms; vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>> m_Dependencies; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures; bool! m_ShaderIsBaked\n"
        );
        let sh_2021_3 = sh_2021_2
            .replace(
                "SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; SerializedProgramParameters m_CommonParameters\n",
                "SerializedPlayerSubProgram: unsigned int m_BlobIndex; vector<data:UInt16> m_KeywordIndices; SInt64 m_ShaderRequirements; SInt8! m_GpuProgramType\n\
                 SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; vector<data:vector<data:SerializedPlayerSubProgram>> m_PlayerSubPrograms; vector<data:vector<data:unsigned int>> m_ParameterBlobIndices; SerializedProgramParameters m_CommonParameters\n",
            )
            .replace(
                "vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>> m_Dependencies",
                "vector<data:UInt8> compressedBlob; vector<data:unsigned int> stageCounts; vector<data:PPtr<Shader>> m_Dependencies",
            );
        let sh_2018_3 = shader_2018_3();
        let sh_2017_4 = sh_2018_3
            .replace(
                "bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant",
                "bool! m_HasInstancingVariant",
            )
            .replace("; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures", "");
        let sh_2019_4 = sh_2018_3
            .replace(
                "vector<data:UInt16> m_KeywordIndices",
                "vector<data:UInt16> m_GlobalKeywordIndices; vector<data:UInt16> m_LocalKeywordIndices",
            )
            .replace(
                "SerializedProgram progDomain; bool",
                "SerializedProgram progDomain; SerializedProgram progRayTracing; bool",
            )
            .replace(
                "vector<data:unsigned int> offsets; vector<data:unsigned int> compressedLengths; vector<data:unsigned int> decompressedLengths",
                "vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths",
            );

        let cs_2022_3 = "ComputeShaderResource: string name; string generatedName; int bindPoint; int samplerBindPoint; int texDimension\n\
             ComputeShaderBuiltinSampler: unsigned int sampler; int bindPoint\n\
             ComputeShaderKernel: vector<data:unsigned int> cbVariantIndices; vector<data:ComputeShaderResource> cbs; vector<data:ComputeShaderResource> textures; vector<data:ComputeShaderBuiltinSampler> builtinSamplers; vector<data:ComputeShaderResource> inBuffers; vector<data:ComputeShaderResource> outBuffers; vector<data:UInt8> code; vector<data:unsigned int>~ threadGroupSize; SInt64 requirements\n\
             ComputeShaderKernelParent: string name; vector<data:ComputeShaderKernel> uniqueVariants; vector<data:pair(string,unsigned int)> variantIndices; vector<data:string> globalKeywords; vector<data:string> localKeywords; vector<data:string> dynamicKeywords\n\
             ComputeShaderParam: string name; int type; unsigned int offset; unsigned int arraySize; unsigned int rowCount; unsigned int colCount\n\
             ComputeShaderCB: string name; int byteSize; vector<data:ComputeShaderParam> params\n\
             ComputeShaderPlatformVariant: int targetRenderer; int targetLevel; vector<data:ComputeShaderKernelParent> kernels; vector<data:ComputeShaderCB> constantBuffers; bool! resourcesResolved\n\
             ComputeShader: string m_Name; vector<data:ComputeShaderPlatformVariant> variants\n";
        let cs_2021_3 = cs_2022_3
            .replace(
                "vector<data:ComputeShaderKernel> uniqueVariants; vector<data:pair(string,unsigned int)> variantIndices",
                "map<data:pair(string,ComputeShaderKernel)>~ variantMap",
            )
            .replace("; vector<data:string> dynamicKeywords", "")
            .replace(
                "vector<data:unsigned int>~ threadGroupSize",
                "staticvector<data:unsigned int>~ threadGroupSize",
            );
        let cs_2020_3 = cs_2021_3.replace("; SInt64 requirements", "");
        let cs_2019_4 = "ComputeShaderResource: string name; string generatedName; int bindPoint; int samplerBindPoint; int texDimension\n\
             ComputeShaderBuiltinSampler: unsigned int sampler; int bindPoint\n\
             ComputeShaderKernel: string name; vector<data:ComputeShaderResource> cbs; vector<data:ComputeShaderResource> textures; vector<data:ComputeShaderBuiltinSampler> builtinSamplers; vector<data:ComputeShaderResource> inBuffers; vector<data:ComputeShaderResource> outBuffers; vector<data:UInt8> code; staticvector<data:unsigned int>~ threadGroupSize\n\
             ComputeShaderParam: string name; int type; unsigned int offset; unsigned int arraySize; unsigned int rowCount; unsigned int colCount\n\
             ComputeShaderCB: string name; int byteSize; vector<data:ComputeShaderParam> params\n\
             ComputeShaderVariant: int targetRenderer; int targetLevel; vector<data:ComputeShaderKernel> kernels; vector<data:ComputeShaderCB> constantBuffers; bool! resourcesResolved\n\
             ComputeShader: string m_Name; vector<data:ComputeShaderVariant> variants\n";
        let cs_2017_4 = format!(
            "{}ComputeBufferCounter: int bindpoint; int offset\n",
            cs_2019_4.replace(
                "int samplerBindPoint; int texDimension",
                "ComputeBufferCounter counter"
            )
        );
        let cs_6000_3 = cs_2022_3
            .replace("int texDimension", "int texDimension; int resType")
            .replace(
                "vector<data:unsigned int>~ threadGroupSize",
                "staticvector<data:unsigned int>~ threadGroupSize",
            );

        let entries: [(i32, &str, &str, &str); 15] = [
            (CLASS_SHADER, "ea424a5fc1e48db62144df956f9e1005", "Shader", &sh_2022_3),
            (CLASS_SHADER, "d8236c9bd87d85edb203acf352348124", "Shader", &sh_2021_2),
            (CLASS_SHADER, "f0c184272a05e54447e36366ec4876a6", "Shader", &sh_2021_3),
            (CLASS_SHADER, "2ec7223dce3af4232b14ae1441bd7999", "Shader", &sh_6000_0),
            (CLASS_SHADER, "57f0dd2d4ef24437b4655529a673a936", "Shader", &sh_6000_3),
            (CLASS_SHADER, "a30e3dcf6c6d25153d6f64e5e41caf4e", "Shader", &sh_2020_3),
            (CLASS_SHADER, "ed2a06ce7fb8203f6efb5ab5e0ce20d5", "Shader", &sh_2019_4),
            (CLASS_SHADER, "8db760073e1392061e4a36995f0735af", "Shader", &sh_2018_3),
            (CLASS_SHADER, "266d53113fa30d2b858f2768f92eaa14", "Shader", &sh_2017_4),
            (CLASS_COMPUTE_SHADER, "43a0948a3f403068c0b31bff90ba0c9a", "ComputeShader", &cs_6000_3),
            (CLASS_COMPUTE_SHADER, "bfdf63ab0ce84d5a2c765ee560d90fe7", "ComputeShader", cs_2022_3),
            (CLASS_COMPUTE_SHADER, "abd9135b8ce83d043fef4e9ec7f53366", "ComputeShader", &cs_2021_3),
            (CLASS_COMPUTE_SHADER, "d0171b849bb064b2424893e7d4809be5", "ComputeShader", &cs_2020_3),
            (CLASS_COMPUTE_SHADER, "1a95529ac2eb1a97cd9d2a4356bd722f", "ComputeShader", cs_2019_4),
            (CLASS_COMPUTE_SHADER, "20291e020d10074c35d8286f5191593f", "ComputeShader", &cs_2017_4),
        ];
        let mut map = BTreeMap::new();
        for (cid, h, root, layout) in entries {
            if let Ok(tree) = tree_from_layout(root, layout) {
                map.insert((cid, hex16(h)), Arc::new(tree));
            }
        }
        map
    })
}

/// Check whether `d` looks like a Unity serialized file (format 17..=22).
pub fn is_serialized(d: &[u8]) -> bool {
    is_serialized_with_len(d, d.len() as u64)
}

/// Check whether `d` (which may be a prefix probe of at least 48 bytes) is the header of a
/// Unity serialized file whose full byte length is `total_len`.
pub fn is_serialized_with_len(d: &[u8], total_len: u64) -> bool {
    if d.len() < 48 {
        return false;
    }
    let Ok(ver) = be_u32(d, 8) else {
        return false;
    };
    if !(17..=22).contains(&ver) || d[16] > 1 {
        return false;
    }
    let (msz, fsz, doff) = if ver >= 22 {
        let (Ok(m), Ok(f), Ok(o)) = (be_u32(d, 20), be_i64(d, 24), be_i64(d, 32)) else {
            return false;
        };
        if f <= 0 || o < 0 {
            return false;
        }
        (u64::from(m), f as u64, o as u64)
    } else {
        let (Ok(m), Ok(f), Ok(o)) = (be_u32(d, 0), be_u32(d, 4), be_u32(d, 12)) else {
            return false;
        };
        (u64::from(m), u64::from(f), u64::from(o))
    };
    fsz == total_len && msz > 0 && msz < fsz && doff <= fsz
}

type TypeEntry = (i32, [u8; 16], Option<Arc<Node>>);
type ObjEntry = (i64, usize, usize, usize);

fn parse_tables(
    d: &[u8],
    common: &BTreeMap<u32, String>,
    want: Option<&BTreeSet<i32>>,
    mut trees: Option<&mut TypeTreeMap>,
) -> Result<(bool, usize, Vec<TypeEntry>, Vec<ObjEntry>)> {
    let ver = be_u32(d, 8)?;
    if !(17..=22).contains(&ver) {
        return Err(PolarError::InvalidInput(format!(
            "serialized file format {ver} is not supported"
        )));
    }
    let mut doff = be_u32(d, 12)? as usize;
    let le = d.get(16).copied().unwrap_or(0) == 0;
    let mut p = 20usize;
    if ver >= 22 {
        doff = be_i64(d, p + 12)? as usize;
        p += 28;
    }
    let mut r = Reader::new(d, le);
    r.p = p;
    let (_, next_p) = cstr(d, r.p)?;
    r.p = next_p;
    let _platform = r.i32()?;
    let tt = r.bool()?;
    let ntypes = r.i32()? as usize;
    let mut tlist = Vec::with_capacity(ntypes);
    for _ in 0..ntypes {
        let cid = r.i32()?;
        let _ = r.u8()?;
        let _ = r.i16()?;
        if cid == 114 {
            let _ = r.take(16)?;
        }
        let hb = r.take(16)?;
        let mut h = [0u8; 16];
        h.copy_from_slice(hb);
        let mut root: Option<Arc<Node>> = None;
        if tt {
            let nn = r.i32()? as usize;
            let sb = r.i32()? as usize;
            let mut raw_nodes = Vec::with_capacity(nn);
            for _ in 0..nn {
                let _v = r.u16()?;
                let lv = r.u8()? as usize;
                let _tf = r.u8()?;
                let to = r.u32()?;
                let no = r.u32()?;
                let bs = r.i32()?;
                let _ix = r.i32()?;
                let mf = r.u32()?;
                if ver >= 19 {
                    let _ = r.u64()?;
                }
                raw_nodes.push((lv, to, no, bs, mf));
            }
            let buf = r.take(sb)?;
            let resolve_str = |o: u32| -> String {
                if (o & 0x8000_0000) != 0 {
                    let key = o & 0x7fff_ffff;
                    common
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| format!("?{key}"))
                } else {
                    let start = o as usize;
                    if let Some(sub) = buf.get(start..) {
                        let end = memchr::memchr(0, sub).unwrap_or(sub.len());
                        String::from_utf8_lossy(&sub[..end]).into_owned()
                    } else {
                        String::new()
                    }
                }
            };
            // Build tree iteratively via stack of (level, Node).
            let mut stack: Vec<(usize, Node)> = Vec::new();
            for (lv, to, no, bs, mf) in raw_nodes {
                while stack.last().is_some_and(|(top_lv, _)| *top_lv >= lv) {
                    if let Some((_, finished)) = stack.pop() {
                        if let Some((_, parent)) = stack.last_mut() {
                            parent.kids.push(finished);
                        } else {
                            root = Some(Arc::new(finished));
                        }
                    }
                }
                let nd = Node {
                    ty: resolve_str(to),
                    name: resolve_str(no),
                    size: bs,
                    flags: mf,
                    kids: Vec::new(),
                };
                stack.push((lv, nd));
            }
            while let Some((_, finished)) = stack.pop() {
                if let Some((_, parent)) = stack.last_mut() {
                    parent.kids.push(finished);
                } else {
                    root = Some(Arc::new(finished));
                }
            }
            if ver >= 21 {
                let n = r.i32()? as usize;
                let _ = r.take(4 * n)?;
            }
            if let Some(ref mut map) = trees {
                if want.is_none_or(|w| w.contains(&cid)) {
                    if let Some(ref rt) = root {
                        map.entry((cid, h)).or_insert_with(|| Arc::clone(rt));
                    }
                }
            }
        } else if let Some(ref map) = trees {
            root = map.get(&(cid, h)).cloned();
        }
        tlist.push((cid, h, root));
    }
    let nobjs = r.i32()? as usize;
    let mut objs = Vec::with_capacity(nobjs);
    for _ in 0..nobjs {
        r.align();
        let pid = r.i64()?;
        let start = if ver >= 22 {
            r.i64()? as usize
        } else {
            r.u32()? as usize
        };
        let size = r.u32()? as usize;
        let ti = r.i32()? as usize;
        objs.push((pid, start, size, ti));
    }
    Ok((le, doff, tlist, objs))
}

/// Decode serialized objects matching `want` class IDs; records discovered type trees into `trees`.
pub fn serialized_objects(
    d: &[u8],
    common: &BTreeMap<u32, String>,
    want: Option<&BTreeSet<i32>>,
    trees: Option<&mut TypeTreeMap>,
) -> Result<Vec<(i32, i64, Value)>> {
    let (le, doff, tlist, objs) = parse_tables(d, common, want, trees)?;
    let mut out = Vec::new();
    for (pid, start, size, ti) in objs {
        let (cid, h, root) = tlist
            .get(ti)
            .ok_or_else(|| PolarError::InvalidInput(format!("Unity invalid type index {ti}")))?;
        if want.is_some_and(|w| !w.contains(cid)) {
            continue;
        }
        let Some(root) = root else {
            let mut hex = String::with_capacity(32);
            for &b in h {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{b:02x}");
            }
            return Err(PolarError::InvalidInput(format!(
                "{NO_TREE_PREFIX}class {cid} (type hash {hex}) has no type tree available"
            )));
        };
        let slice = d.get(doff + start..doff + start + size).ok_or_else(|| {
            PolarError::InvalidInput("Unity serialized object out of bounds".to_owned())
        })?;
        let mut r = Reader::new(slice, le);
        out.push((*cid, pid, read_node(&mut r, root)?));
    }
    Ok(out)
}

/// Extract `(path_id, name, script_bytes)` for `TextAsset` objects without requiring type trees.
pub fn text_assets<'a>(
    d: &'a [u8],
    common: &BTreeMap<u32, String>,
) -> Result<Vec<(i64, String, &'a [u8])>> {
    let mut want = BTreeSet::new();
    want.insert(CLASS_TEXT_ASSET);
    let (le, doff, tlist, objs) = parse_tables(d, common, Some(&want), None)?;
    let mut out = Vec::new();
    for (pid, start, size, ti) in objs {
        if tlist.get(ti).map(|t| t.0) != Some(CLASS_TEXT_ASSET) {
            continue;
        }
        let Some(slice) = d.get(doff + start..doff + start + size) else {
            continue;
        };
        if slice.len() < 8 {
            continue;
        }
        let mut r = Reader::new(slice, le);
        let Ok(ln) = r.i32() else { continue };
        if ln < 0 || (ln as usize) > slice.len() - 8 {
            continue;
        }
        let Ok(name_bytes) = r.take(ln as usize) else {
            continue;
        };
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        r.align();
        if r.p + 4 > slice.len() {
            continue;
        }
        let Ok(sln) = r.i32() else { continue };
        if sln < 0 || (sln as usize) > slice.len() - r.p {
            continue;
        }
        let script = &slice[r.p..r.p + sln as usize];
        out.push((pid, name, script));
    }
    Ok(out)
}

/// Extract `(platform, subprogram_index, subprogram_bytes)` from a decoded `Shader` object.
pub fn shader_programs(
    sh: &Value,
    only: Option<&BTreeSet<usize>>,
) -> Result<Vec<(u32, usize, Vec<u8>)>> {
    let blob = sh
        .get("compressedBlob")
        .and_then(Value::as_bytes)
        .ok_or_else(|| PolarError::InvalidInput("Shader missing compressedBlob".to_owned()))?;
    let platforms = sh
        .get("platforms")
        .and_then(Value::as_array)
        .ok_or_else(|| PolarError::InvalidInput("Shader missing platforms".to_owned()))?;
    let offsets = sh
        .get("offsets")
        .and_then(Value::as_array)
        .ok_or_else(|| PolarError::InvalidInput("Shader missing offsets".to_owned()))?;
    let clens = sh
        .get("compressedLengths")
        .and_then(Value::as_array)
        .ok_or_else(|| PolarError::InvalidInput("Shader missing compressedLengths".to_owned()))?;
    let dlens = sh
        .get("decompressedLengths")
        .and_then(Value::as_array)
        .ok_or_else(|| PolarError::InvalidInput("Shader missing decompressedLengths".to_owned()))?;

    let mut out = Vec::new();
    for (i, plat_v) in platforms.iter().enumerate() {
        let plat = plat_v.as_u64().unwrap_or(0) as u32;
        let off_v = offsets.get(i).ok_or_else(|| {
            PolarError::InvalidInput("Shader offsets index out of range".to_owned())
        })?;
        let clen_v = clens.get(i).ok_or_else(|| {
            PolarError::InvalidInput("Shader compressedLengths index out of range".to_owned())
        })?;
        let dlen_v = dlens.get(i).ok_or_else(|| {
            PolarError::InvalidInput("Shader decompressedLengths index out of range".to_owned())
        })?;

        if let Some(o_arr) = off_v.as_array() {
            let c_arr = clen_v.as_array().ok_or_else(|| {
                PolarError::InvalidInput("Shader compressedLengths mismatch".to_owned())
            })?;
            let d_arr = dlen_v.as_array().ok_or_else(|| {
                PolarError::InvalidInput("Shader decompressedLengths mismatch".to_owned())
            })?;
            let mut segs = Vec::with_capacity(o_arr.len());
            for ((ov, cv), dv) in o_arr.iter().zip(c_arr.iter()).zip(d_arr.iter()) {
                let o = ov.as_u64().unwrap_or(0) as usize;
                let c = cv.as_u64().unwrap_or(0) as usize;
                let u = dv.as_u64().unwrap_or(0) as usize;
                let slice = blob.get(o..o + c).ok_or_else(|| {
                    PolarError::InvalidInput(
                        "Shader compressedBlob segment out of bounds".to_owned(),
                    )
                })?;
                segs.push(lz4_decomp(slice, u)?);
            }
            if segs.is_empty() {
                continue;
            }
            let s0 = &segs[0];
            if s0.len() < 4 {
                return Err(PolarError::InvalidInput(
                    "Shader segment 0 truncated".to_owned(),
                ));
            }
            let n = u32::from_le_bytes([s0[0], s0[1], s0[2], s0[3]]) as usize;
            for k in 0..n {
                let base = 4 + 12 * k;
                if base + 12 > s0.len() {
                    return Err(PolarError::InvalidInput(
                        "Shader subprogram table truncated".to_owned(),
                    ));
                }
                let off = u32::from_le_bytes([s0[base], s0[base + 1], s0[base + 2], s0[base + 3]])
                    as usize;
                let ln =
                    u32::from_le_bytes([s0[base + 4], s0[base + 5], s0[base + 6], s0[base + 7]])
                        as usize;
                let seg =
                    u32::from_le_bytes([s0[base + 8], s0[base + 9], s0[base + 10], s0[base + 11]])
                        as usize;
                if only.is_none_or(|set| set.contains(&k)) {
                    let seg_bytes = segs.get(seg).ok_or_else(|| {
                        PolarError::InvalidInput(format!("Shader invalid segment {seg}"))
                    })?;
                    let sub = seg_bytes.get(off..off + ln).ok_or_else(|| {
                        PolarError::InvalidInput("Shader subprogram range out of bounds".to_owned())
                    })?;
                    out.push((plat, k, sub.to_vec()));
                }
            }
        } else {
            let o = off_v.as_u64().unwrap_or(0) as usize;
            let c = clen_v.as_u64().unwrap_or(0) as usize;
            let u = dlen_v.as_u64().unwrap_or(0) as usize;
            let slice = blob.get(o..o + c).ok_or_else(|| {
                PolarError::InvalidInput("Shader legacy compressedBlob out of bounds".to_owned())
            })?;
            let s0 = lz4_decomp(slice, u)?;
            if s0.len() < 4 {
                return Err(PolarError::InvalidInput(
                    "Shader legacy segment truncated".to_owned(),
                ));
            }
            let n = u32::from_le_bytes([s0[0], s0[1], s0[2], s0[3]]) as usize;
            for k in 0..n {
                let base = 4 + 8 * k;
                if base + 8 > s0.len() {
                    return Err(PolarError::InvalidInput(
                        "Shader legacy table truncated".to_owned(),
                    ));
                }
                let off = u32::from_le_bytes([s0[base], s0[base + 1], s0[base + 2], s0[base + 3]])
                    as usize;
                let ln =
                    u32::from_le_bytes([s0[base + 4], s0[base + 5], s0[base + 6], s0[base + 7]])
                        as usize;
                if only.is_none_or(|set| set.contains(&k)) {
                    let sub = s0.get(off..off + ln).ok_or_else(|| {
                        PolarError::InvalidInput(
                            "Shader legacy subprogram out of bounds".to_owned(),
                        )
                    })?;
                    out.push((plat, k, sub.to_vec()));
                }
            }
        }
    }
    Ok(out)
}

/// Decoded Unity subprogram header + code bytes.
pub struct Subprogram<'a> {
    pub version: i32,
    pub program_type: i32,
    pub keywords: Vec<String>,
    pub local_keywords: Vec<String>,
    pub code: &'a [u8],
    pub end_offset: usize,
}

/// Parse a Unity subprogram blob header and return its embedded program code slice.
pub fn subprogram(b: &[u8]) -> Result<Subprogram<'_>> {
    let mut r = Reader::new(b, true);
    let version = r.i32()?;
    let program_type = r.i32()?;
    let _ = r.take(12)?;
    if version >= 201608170 {
        let _ = r.take(4)?;
    }
    let read_strs = |r: &mut Reader<'_>| -> Result<Vec<String>> {
        let count = r.i32()? as usize;
        let mut out = Vec::with_capacity(count.min(4096));
        for _ in 0..count {
            let ln = r.i32()? as usize;
            let raw = r.take(ln)?;
            out.push(String::from_utf8_lossy(raw).into_owned());
            r.align();
        }
        Ok(out)
    };
    let keywords = read_strs(&mut r)?;
    let local_keywords = if (201806140..202012090).contains(&version) {
        read_strs(&mut r)?
    } else {
        Vec::new()
    };
    let ln = r.i32()? as usize;
    let code = r.take(ln)?;
    r.align();
    Ok(Subprogram {
        version,
        program_type,
        keywords,
        local_keywords,
        code,
        end_offset: r.p,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_trees_all_15_compile_cleanly() {
        let trees = known_trees();
        assert_eq!(trees.len(), 15);
    }

    #[test]
    fn is_serialized_with_len_accepts_streaming_prefix() {
        let mut hdr = [0u8; 64];
        hdr[8..12].copy_from_slice(&22u32.to_be_bytes());
        hdr[16] = 0; // little-endian
        hdr[20..24].copy_from_slice(&65_658u32.to_be_bytes());
        hdr[24..32].copy_from_slice(&42_814_936i64.to_be_bytes());
        hdr[32..40].copy_from_slice(&65_712i64.to_be_bytes());
        assert!(!is_serialized(&hdr));
        assert!(is_serialized_with_len(&hdr, 42_814_936));
        assert!(!is_serialized_with_len(&hdr, 42_814_935));
    }

    #[test]
    fn common_strings_extracts_table() {
        let mut img = b"prefix\0AABB\0AnimationClip\0AnimationCurve\0Shader\0\0rest".to_vec();
        img.extend_from_slice(b"trailing");
        let tab = common_strings(&img).unwrap();
        assert_eq!(tab.get(&0).map(String::as_str), Some("AABB"));
        assert_eq!(tab.get(&5).map(String::as_str), Some("AnimationClip"));
        assert_eq!(tab.get(&19).map(String::as_str), Some("AnimationCurve"));
        assert_eq!(tab.get(&34).map(String::as_str), Some("Shader"));
    }
}
