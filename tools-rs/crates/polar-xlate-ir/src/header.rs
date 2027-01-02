// SPDX-License-Identifier: MIT
//! Maxwell (0x50-byte SPH v3) and Ampere SM86 (0x80-byte SPH v4) shader program header parser
//! ported 1:1 from `Translation/ShaderHeader.cs` and `Ryujinx.Common/Utilities/BitfieldExtensions.cs`.

use crate::accessor::GpuAccessor;
use crate::types::{OutputTopology, ShaderStage};
use crate::{XlateError, XlateResult};

/// Maxwell graphics shader program header size in bytes (`Translator.HeaderSize`).
pub const MAXWELL_HEADER_SIZE: usize = 0x50;
/// Ampere SM86 (NVN2 / Switch 2) graphics shader program header size in bytes (`Translator.AmpereHeaderSize`).
pub const AMPERE_HEADER_SIZE: usize = 0x80;

/// Unsigned bitfield extraction helpers matching `Ryujinx.Common.Utilities.BitfieldExtensions`.
pub mod bitfield {
    #[inline]
    pub const fn extract_bit_u32(value: u32, lsb: u32) -> bool {
        ((value >> (lsb & 31)) & 1) != 0
    }

    #[inline]
    pub const fn extract_u32(value: u32, lsb: u32, length: u32) -> u32 {
        if length == 0 {
            return 0;
        }
        let mask = if length >= 32 {
            u32::MAX
        } else {
            u32::MAX >> (32 - length)
        };
        (value >> (lsb & 31)) & mask
    }

    #[inline]
    pub const fn extract_sx_i32(value: i32, lsb: u32, length: u32) -> i32 {
        if length == 0 {
            return 0;
        }
        if length >= 32 {
            return value;
        }
        let shift = lsb & 31;
        value
            .wrapping_shl(32u32.wrapping_sub(shift.wrapping_add(length)))
            .wrapping_shr(32 - length)
    }

    #[inline]
    pub const fn extract_bit_u64(value: u64, lsb: u32) -> bool {
        ((value >> (lsb & 63)) & 1) != 0
    }

    #[inline]
    pub const fn extract_u64(value: u64, lsb: u32, length: u32) -> u64 {
        if length == 0 {
            return 0;
        }
        let mask = if length >= 64 {
            u64::MAX
        } else {
            u64::MAX >> (64 - length)
        };
        (value >> (lsb & 63)) & mask
    }

    #[inline]
    pub const fn extract_sx_i64(value: i64, lsb: u32, length: u32) -> i64 {
        if length == 0 {
            return 0;
        }
        if length >= 64 {
            return value;
        }
        let shift = lsb & 63;
        value
            .wrapping_shl(64u32.wrapping_sub(shift.wrapping_add(length)))
            .wrapping_shr(64 - length)
    }
}

/// Fragment shader attribute interpolation mode (`PixelImap`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum PixelImap {
    #[default]
    Unused = 0,
    Constant = 1,
    Perspective = 2,
    ScreenLinear = 3,
}

impl PixelImap {
    #[inline]
    pub const fn from_u8(raw: u8) -> Self {
        match raw & 3 {
            0 => Self::Unused,
            1 => Self::Constant,
            2 => Self::Perspective,
            _ => Self::ScreenLinear,
        }
    }
}

/// Per-component fragment attribute interpolation modes (`ImapPixelType`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImapPixelType {
    pub x: PixelImap,
    pub y: PixelImap,
    pub z: PixelImap,
    pub w: PixelImap,
}

impl ImapPixelType {
    #[inline]
    pub const fn new(x: PixelImap, y: PixelImap, z: PixelImap, w: PixelImap) -> Self {
        Self { x, y, z, w }
    }

    /// Return the first non-unused component interpolation mode (`ImapPixelType.GetFirstUsedType`).
    #[inline]
    pub const fn first_used_type(self) -> PixelImap {
        if !matches!(self.x, PixelImap::Unused) {
            return self.x;
        }
        if !matches!(self.y, PixelImap::Unused) {
            return self.y;
        }
        if !matches!(self.z, PixelImap::Unused) {
            return self.z;
        }
        self.w
    }
}

/// Decoded NVIDIA Maxwell (0x50 B) or Ampere SM86 (0x80 B) Shader Program Header (`ShaderHeader.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderHeader {
    pub header_size: usize,
    pub sph_type: i32,
    pub version: i32,
    pub stage: ShaderStage,
    pub mrt_enable: bool,
    pub kills_pixels: bool,
    pub does_global_store: bool,
    pub sass_version: i32,
    pub gp_passthrough: bool,
    pub does_load_or_store: bool,
    pub does_fp64: bool,
    pub stream_out_mask: i32,
    pub shader_local_memory_low_size: i32,
    pub per_patch_attribute_count: i32,
    pub shader_local_memory_high_size: i32,
    pub threads_per_input_primitive: i32,
    pub shader_local_memory_crs_size: i32,
    /// Raw 4-bit `OutputTopology` field (`commonWord3[24..28]`).
    pub output_topology_raw: i32,
    pub output_topology: Option<OutputTopology>,
    pub max_output_vertex_count: i32,
    pub store_req_start: i32,
    pub store_req_end: i32,
    pub imap_types: [ImapPixelType; 32],
    pub omap_targets: i32,
    pub omap_sample_mask: bool,
    pub omap_depth: bool,
    /// `nxnative:` byte offsets (`bit * 4`) of attribute words written by a non-fragment graphics
    /// shader from the 240-bit OMAP at header offset `0x32` (`DirectCbeWrites`). `None` for fragment.
    pub output_words: Option<Vec<i32>>,
}

impl ShaderHeader {
    /// Parse a Shader Program Header from raw shader bytes starting at offset 0.
    ///
    /// For Maxwell (`is_ampere = false`), requires at least `0x50` bytes.
    /// For Ampere SM86 (`is_ampere = true`), requires at least `0x80` bytes (the first `0x50` bytes
    /// carry the common SPH fields identically to Maxwell SPH v3).
    pub fn parse_bytes(bytes: &[u8], is_ampere: bool) -> XlateResult<Self> {
        let header_size = if is_ampere {
            AMPERE_HEADER_SIZE
        } else {
            MAXWELL_HEADER_SIZE
        };
        if bytes.len() < header_size {
            return Err(XlateError::InvalidHeader(format!(
                "shader header too short: got {} bytes, need at least 0x{header_size:x}",
                bytes.len()
            )));
        }

        let mut words = [0u32; 20];
        for (dst, chunk) in words
            .iter_mut()
            .zip(bytes[..MAXWELL_HEADER_SIZE].as_chunks::<4>().0)
        {
            *dst = u32::from_le_bytes(*chunk);
        }

        let w0 = words[0];
        let w1 = words[1];
        let w2 = words[2];
        let w3 = words[3];
        let w4 = words[4];

        let sph_type = bitfield::extract_u32(w0, 0, 5) as i32;
        let version = bitfield::extract_u32(w0, 5, 5) as i32;

        let stage = match bitfield::extract_u32(w0, 10, 4) {
            0 | 1 => ShaderStage::Vertex, // C#: Compute (0) maps to Vertex
            2 => ShaderStage::TessellationControl,
            3 => ShaderStage::TessellationEvaluation,
            4 => ShaderStage::Geometry,
            5 => ShaderStage::Fragment,
            other => {
                return Err(XlateError::InvalidHeader(format!(
                    "unknown SPH stage value {other}"
                )));
            }
        };

        let mrt_enable = bitfield::extract_bit_u32(w0, 14);
        let kills_pixels = bitfield::extract_bit_u32(w0, 15);
        let does_global_store = bitfield::extract_bit_u32(w0, 16);
        let sass_version = bitfield::extract_u32(w0, 17, 4) as i32;
        let gp_passthrough = bitfield::extract_bit_u32(w0, 24);
        let does_load_or_store = bitfield::extract_bit_u32(w0, 26);
        let does_fp64 = bitfield::extract_bit_u32(w0, 27);
        let stream_out_mask = bitfield::extract_u32(w0, 28, 4) as i32;

        let shader_local_memory_low_size = bitfield::extract_u32(w1, 0, 24) as i32;
        let per_patch_attribute_count = bitfield::extract_u32(w1, 24, 8) as i32;

        let shader_local_memory_high_size = bitfield::extract_u32(w2, 0, 24) as i32;
        let threads_per_input_primitive = bitfield::extract_u32(w2, 24, 8) as i32;

        let shader_local_memory_crs_size = bitfield::extract_u32(w3, 0, 24) as i32;
        let output_topology_raw = bitfield::extract_u32(w3, 24, 4) as i32;
        let output_topology = OutputTopology::from_i32(output_topology_raw);

        let max_output_vertex_count = bitfield::extract_u32(w4, 0, 12) as i32;
        let store_req_start = bitfield::extract_u32(w4, 12, 8) as i32;
        let store_req_end = bitfield::extract_u32(w4, 24, 8) as i32;

        let mut imap_types = [ImapPixelType::default(); 32];
        for (i, slot) in imap_types.iter_mut().enumerate() {
            let imap = ((words[6 + (i >> 2)] >> ((i & 3) * 8)) & 0xff) as u8;
            *slot = ImapPixelType::new(
                PixelImap::from_u8(imap),
                PixelImap::from_u8(imap >> 2),
                PixelImap::from_u8(imap >> 4),
                PixelImap::from_u8(imap >> 6),
            );
        }

        let omap_targets = words[18] as i32;
        let type2_omap = words[19];
        let omap_sample_mask = bitfield::extract_bit_u32(type2_omap, 0);
        let omap_depth = bitfield::extract_bit_u32(type2_omap, 1);

        let output_words = if stage != ShaderStage::Fragment {
            let mut out = Vec::new();
            for bit in 0..240usize {
                if (bytes[0x32 + (bit >> 3)] & (1u8 << (bit & 7))) != 0 {
                    out.push((bit as i32) * 4);
                }
            }
            Some(out)
        } else {
            None
        };

        Ok(Self {
            header_size,
            sph_type,
            version,
            stage,
            mrt_enable,
            kills_pixels,
            does_global_store,
            sass_version,
            gp_passthrough,
            does_load_or_store,
            does_fp64,
            stream_out_mask,
            shader_local_memory_low_size,
            per_patch_attribute_count,
            shader_local_memory_high_size,
            threads_per_input_primitive,
            shader_local_memory_crs_size,
            output_topology_raw,
            output_topology,
            max_output_vertex_count,
            store_req_start,
            store_req_end,
            imap_types,
            omap_targets,
            omap_sample_mask,
            omap_depth,
            output_words,
        })
    }

    /// Parse a Shader Program Header from a [`GpuAccessor`] at `address`.
    pub fn parse_accessor(
        accessor: &dyn GpuAccessor,
        address: u64,
        is_ampere: bool,
    ) -> XlateResult<Self> {
        Self::parse_bytes(accessor.get_code_bytes(address), is_ampere)
    }

    /// Total local memory size (`ShaderLocalMemoryLowSize + ShaderLocalMemoryHighSize`).
    #[inline]
    pub const fn local_memory_size(&self) -> i32 {
        self.shader_local_memory_low_size
            .wrapping_add(self.shader_local_memory_high_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    #[test]
    fn bitfield_extraction_matches_csharp_semantics() {
        assert!(bitfield::extract_bit_u32(0x8000_0000, 31));
        assert!(!bitfield::extract_bit_u32(0x7fff_ffff, 31));
        assert_eq!(bitfield::extract_u32(0xABCD_1234, 24, 8), 0xAB);
        assert_eq!(bitfield::extract_sx_i32(0x0000_00FF, 0, 8), -1);
        assert_eq!(bitfield::extract_sx_i32(0x0000_007F, 0, 8), 127);
        assert_eq!(bitfield::extract_u64(0xF000_0000_0000_0001, 60, 4), 0xF);
        assert_eq!(bitfield::extract_sx_i64(0x10, 0, 5), -16);
    }

    #[test]
    fn synthetic_maxwell_and_ampere_sph_parsing_and_output_words() {
        // Synthetic Maxwell fragment header (0x50 bytes).
        let mut raw = vec![0u8; MAXWELL_HEADER_SIZE];
        let w0: u32 = 2 // sph_type = 2 (PS)
            | (3 << 5) // version = 3 (Maxwell)
            | (5 << 10) // stage = Fragment (5)
            | (1 << 14) // mrt_enable
            | (1 << 15) // kills_pixels
            | (1 << 27) // does_fp64
            | (0xA << 28); // stream_out_mask
        let w1: u32 = 0x100 | (4 << 24);
        let w2: u32 = 0x200 | (2 << 24);
        let w3: u32 = 0x30 | (7 << 24); // TriangleStrip (7)
        let w4: u32 = 64 | (3 << 12) | (9 << 24);
        raw[0..4].copy_from_slice(&w0.to_le_bytes());
        raw[4..8].copy_from_slice(&w1.to_le_bytes());
        raw[8..12].copy_from_slice(&w2.to_le_bytes());
        raw[12..16].copy_from_slice(&w3.to_le_bytes());
        raw[16..20].copy_from_slice(&w4.to_le_bytes());
        // imap word 0 (header[6], byte 0x18): attr 0 = (Unused, Constant, Perspective, ScreenLinear) = 0b11_10_01_00 = 0xE4
        raw[0x18] = 0xE4;
        // omap_targets (header[18], byte 0x48) = 0xF
        raw[0x48..0x4C].copy_from_slice(&0x0000_000Fu32.to_le_bytes());
        // type2_omap (header[19], byte 0x4C) = sample_mask (bit 0) | depth (bit 1)
        raw[0x4C..0x50].copy_from_slice(&0x0000_0003u32.to_le_bytes());

        let ps = ShaderHeader::parse_bytes(&raw, false);
        assert!(ps.is_ok());
        if let Ok(h) = ps {
            assert_eq!(h.header_size, 0x50);
            assert_eq!(h.sph_type, 2);
            assert_eq!(h.version, 3);
            assert_eq!(h.stage, ShaderStage::Fragment);
            assert!(h.mrt_enable);
            assert!(h.kills_pixels);
            assert!(h.does_fp64);
            assert_eq!(h.stream_out_mask, 0xA);
            assert_eq!(h.local_memory_size(), 0x300);
            assert_eq!(h.per_patch_attribute_count, 4);
            assert_eq!(h.threads_per_input_primitive, 2);
            assert_eq!(h.shader_local_memory_crs_size, 0x30);
            assert_eq!(h.output_topology, Some(OutputTopology::TriangleStrip));
            assert_eq!(h.max_output_vertex_count, 64);
            assert_eq!(h.store_req_start, 3);
            assert_eq!(h.store_req_end, 9);
            assert_eq!(
                h.imap_types[0],
                ImapPixelType::new(
                    PixelImap::Unused,
                    PixelImap::Constant,
                    PixelImap::Perspective,
                    PixelImap::ScreenLinear
                )
            );
            assert_eq!(h.imap_types[0].first_used_type(), PixelImap::Constant);
            assert_eq!(h.omap_targets, 0xF);
            assert!(h.omap_sample_mask);
            assert!(h.omap_depth);
            assert!(h.output_words.is_none());
        }

        // Ampere rejects 0x50-byte buffer (needs 0x80).
        assert!(ShaderHeader::parse_bytes(&raw, true).is_err());

        // Synthetic Ampere SM86 vertex header (0x80 bytes) with OMAP bits at 0x32.
        let mut amp = vec![0u8; AMPERE_HEADER_SIZE];
        let aw0: u32 = 1 | (4 << 5); // stage bits 10..14 = 0 (Compute), coerces to Vertex
        amp[0..4].copy_from_slice(&aw0.to_le_bytes());
        // Set OMAP bit 0 (byte 0x32 bit 0 -> word 0) and bit 16 (byte 0x34 bit 0 -> word 0x40)
        amp[0x32] = 0b0000_0001;
        amp[0x34] = 0b0000_0001;

        let vs = ShaderHeader::parse_bytes(&amp, true);
        assert!(vs.is_ok());
        if let Ok(h) = vs {
            assert_eq!(h.header_size, 0x80);
            assert_eq!(h.version, 4);
            assert_eq!(h.stage, ShaderStage::Vertex);
            assert_eq!(h.output_words, Some(vec![0, 0x40]));
        }
    }

    #[test]
    fn layer_b_corpus_sph_parsing_parity_when_present() {
        let jobs_path = Path::new("/mnt/hdd/polar-xlate-corpus/layer_b/jobs_ok.json");
        let gt_dir = Path::new("/mnt/hdd/polar-xlate-corpus/layer_b/ground_truth");
        if !jobs_path.is_file() || !gt_dir.is_dir() {
            // Corpus lives outside git on dev HDD; skip cleanly in CI.
            return;
        }

        let text = match fs::read_to_string(jobs_path) {
            Ok(t) => t,
            Err(_) => return,
        };
        let jobs: Vec<serde_json::Value> = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => return,
        };

        let mut maxwell_checked = 0usize;
        let mut ampere_checked = 0usize;

        for job in &jobs {
            let stage_str = job
                .get("stage")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if stage_str == "cs" {
                continue; // Compute shaders have no graphics SPH.
            }
            let key = job
                .get("key")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let code_path = job
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let is_ampere = job.get("arch").and_then(serde_json::Value::as_str) == Some("sm86");

            let bytes = match fs::read(code_path) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let hdr = match ShaderHeader::parse_bytes(&bytes, is_ampere) {
                Ok(h) => h,
                Err(e) => {
                    panic!("SPH parse failed for {key} ({stage_str}, ampere={is_ampere}): {e}")
                }
            };

            let expected_stage = match stage_str {
                "vs" => ShaderStage::Vertex,
                "hs" => ShaderStage::TessellationControl,
                "ds" => ShaderStage::TessellationEvaluation,
                "gs" => ShaderStage::Geometry,
                "ps" => ShaderStage::Fragment,
                _ => continue,
            };
            assert_eq!(hdr.stage, expected_stage, "stage mismatch on {key}");
            assert_eq!(
                hdr.header_size,
                if is_ampere {
                    AMPERE_HEADER_SIZE
                } else {
                    MAXWELL_HEADER_SIZE
                }
            );
            assert_eq!(
                hdr.output_words.is_some(),
                expected_stage != ShaderStage::Fragment
            );

            // Cross-check C# ground-truth res.json `frag_out_map` on fragment shaders.
            if expected_stage == ShaderStage::Fragment {
                let res_path = gt_dir.join(format!("{key}.res.json"));
                if let Ok(res_text) = fs::read_to_string(res_path) {
                    if let Ok(res_val) = serde_json::from_str::<serde_json::Value>(&res_text) {
                        if let Some(fom) = res_val
                            .get("frag_out_map")
                            .and_then(serde_json::Value::as_i64)
                        {
                            // Program.cs records FragmentOutputMap derived from OmapTargets (enabled targets).
                            // If OmapTargets == 0 then frag_out_map must be 0.
                            if hdr.omap_targets == 0 {
                                assert_eq!(fom, 0, "frag_out_map mismatch on {key}");
                            }
                        }
                    }
                }
            }

            if is_ampere {
                ampere_checked += 1;
            } else {
                maxwell_checked += 1;
            }
        }

        assert!(
            maxwell_checked > 300,
            "expected Maxwell graphics shaders in Layer B, got {maxwell_checked}"
        );
        assert!(
            ampere_checked > 100,
            "expected Ampere graphics shaders in Layer B, got {ampere_checked}"
        );
        assert!(maxwell_checked + ampere_checked > 400);
    }
}
