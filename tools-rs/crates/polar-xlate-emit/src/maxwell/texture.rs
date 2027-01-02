// SPDX-License-Identifier: MIT
//! Maxwell texture sampling, fetch, gather, derivative, LOD, and query emitters
//! (`TEX*`, `TLD*`, `TMML*`, `TXD*`, `TXQ*`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Instructions/InstEmitTexture.cs`.
//!
//! Includes Polar `nxnative:` patches:
//! - `NX-075`: `TLD` 1D texel fetch wraps `x` into 16384-wide 2D rows `(x & 0x3FFF, x >> 14)`
//!   and calls `record_texel_fetch_1d` when descriptor type is not `TextureBuffer`.
//! - `NX-076`: `TLDS` `Texture1DLodZero` wraps `x` into 16384-wide 2D rows and calls
//!   `record_texel_fetch_1d` when descriptor type is not `TextureBuffer`.
//! - Banana Native `TMML`: clamps negative LOD to `0.0` before converting unsigned to 24.8.

use polar_xlate_decoders::inst_decoders::{
    InstTex, InstTexB, InstTexs, InstTld, InstTld4, InstTld4B, InstTld4s, InstTldB, InstTlds,
    InstTmml, InstTmmlB, InstTxd, InstTxdB, InstTxq, InstTxqB, Lod, TexComp, TexDim, TexOffset,
    TexQuery, TexsTarget, TldsTarget,
};
use polar_xlate_ir::{
    register_consts, Instruction, OperandId, RegisterType, SamplerType, SetBindingPair,
    TextureFlags, TextureFormat, TextureOpMeta, XlateError, XlateResult,
};

use super::core::SAMPLE_1D_AS_2D;
use crate::EmitterContext;

const MASK_LUT: [[i32; 8]; 2] = [
    [
        0b0001, 0b0010, 0b0100, 0b1000, 0b0011, 0b1001, 0b1010, 0b1100,
    ],
    [
        0b0111, 0b1011, 0b1101, 0b1110, 0b1111, 0b0000, 0b0000, 0b0000,
    ],
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TexsType {
    Texs,
    Tlds,
    Tld4s,
}

pub fn emit_tex(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTex);
    emit_tex_inner(
        context,
        TextureFlags::NONE,
        op.dim(),
        op.lod(),
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        false,
        op.dc(),
        op.aoffi(),
    )
}

pub fn emit_tex_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTexB);
    emit_tex_inner(
        context,
        TextureFlags::BINDLESS,
        op.dim(),
        op.lodb(),
        0,
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        false,
        op.dc(),
        op.aoffib(),
    )
}

pub fn emit_texs(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTexs);
    emit_texs_inner(
        context,
        TexsType::Texs,
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.dest2(),
        false,
    )
}

pub fn emit_texs_f16(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTexs);
    emit_texs_inner(
        context,
        TexsType::Texs,
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.dest2(),
        true,
    )
}

pub fn emit_tld(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTld);
    let lod = if op.lod() { Lod::LL } else { Lod::LZ };
    emit_tex_inner(
        context,
        TextureFlags::INT_COORDS,
        op.dim(),
        lod,
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.ms(),
        false,
        op.toff(),
    )
}

pub fn emit_tld_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTldB);
    let flags = TextureFlags::INT_COORDS | TextureFlags::BINDLESS;
    let lod = if op.lod() { Lod::LL } else { Lod::LZ };
    emit_tex_inner(
        context,
        flags,
        op.dim(),
        lod,
        0,
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.ms(),
        false,
        op.toff(),
    )
}

pub fn emit_tlds(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTlds);
    emit_texs_inner(
        context,
        TexsType::Tlds,
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.dest2(),
        false,
    )
}

pub fn emit_tlds_f16(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTlds);
    emit_texs_inner(
        context,
        TexsType::Tlds,
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.dest2(),
        true,
    )
}

pub fn emit_tld4(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTld4);
    emit_tld4_inner(
        context,
        op.dim(),
        op.tex_comp(),
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.toff(),
        op.dc(),
        false,
    )
}

pub fn emit_tld4_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTld4B);
    emit_tld4_inner(
        context,
        op.dim(),
        op.tex_comp(),
        0,
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.toff(),
        op.dc(),
        true,
    )
}

pub fn emit_tld4s(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTld4s);
    emit_texs_inner(
        context,
        TexsType::Tld4s,
        op.tid_b(),
        4,
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.dest2(),
        false,
    )
}

pub fn emit_tld4s_f16(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTld4s);
    emit_texs_inner(
        context,
        TexsType::Tld4s,
        op.tid_b(),
        4,
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.dest2(),
        true,
    )
}

pub fn emit_tmml(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTmml);
    emit_tmml_inner(
        context,
        op.dim(),
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        false,
    )
}

pub fn emit_tmml_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTmmlB);
    emit_tmml_inner(
        context,
        op.dim(),
        0,
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        true,
    )
}

pub fn emit_txd(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTxd);
    emit_txd_inner(
        context,
        op.dim(),
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.toff(),
        false,
    )
}

pub fn emit_txd_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTxdB);
    emit_txd_inner(
        context,
        op.dim(),
        0,
        op.w_mask(),
        op.src_a(),
        op.src_b(),
        op.dest(),
        op.toff(),
        true,
    )
}

pub fn emit_txq(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTxq);
    emit_txq_inner(
        context,
        op.tex_query(),
        op.tid_b(),
        op.w_mask(),
        op.src_a(),
        op.dest(),
        false,
    )
}

pub fn emit_txq_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstTxqB);
    emit_txq_inner(
        context,
        op.tex_query(),
        0,
        op.w_mask(),
        op.src_a(),
        op.dest(),
        true,
    )
}

fn next_reg_copy(context: &mut EmitterContext<'_>, reg: &mut i32) -> OperandId {
    if *reg > register_consts::REGISTER_ZERO_INDEX {
        return context.const_i32(0);
    }
    let idx = *reg;
    *reg += 1;
    let r = context.register_parts(idx, RegisterType::Gpr);
    context.copy_to_local(r)
}

fn next_dest_reg(context: &mut EmitterContext<'_>, dest: &mut i32) -> Option<OperandId> {
    if *dest >= register_consts::REGISTER_ZERO_INDEX {
        return None;
    }
    let idx = *dest;
    *dest += 1;
    Some(context.register_parts(idx, RegisterType::Gpr))
}

#[allow(clippy::too_many_arguments)]
fn emit_tex_inner(
    context: &mut EmitterContext<'_>,
    mut flags: TextureFlags,
    dimensions: TexDim,
    lod_mode: Lod,
    imm: i32,
    component_mask: i32,
    mut ra_index: i32,
    mut rb_index: i32,
    rd_index: i32,
    is_multisample: bool,
    has_depth_compare: bool,
    has_offset: bool,
) -> XlateResult<()> {
    if rd_index == register_consts::REGISTER_ZERO_INDEX {
        return Ok(());
    }

    let mut ty = convert_sampler_type_dim(dimensions)?;
    let is_array = ty.contains(SamplerType::ARRAY);
    let is_bindless = flags.contains(TextureFlags::BINDLESS);

    let array_index = if is_array {
        Some(next_reg_copy(context, &mut ra_index))
    } else {
        None
    };

    let mut sources = Vec::with_capacity(12);
    if is_bindless {
        sources.push(next_reg_copy(context, &mut rb_index));
    }

    let has_lod = lod_mode.raw() > Lod::LZ.raw();
    let mut wrap_1d = false;

    if ty == SamplerType::TEXTURE_1D
        && (flags & !TextureFlags::BINDLESS) == TextureFlags::INT_COORDS
        && !(has_lod || has_depth_compare || has_offset || is_array || is_multisample)
    {
        let is_type_buffer = is_bindless
            || context.env_mut().is_some_and(|env| {
                env.gpu_accessor
                    .query_sampler_type(imm, TextureOpMeta::DEFAULT_CBUF_SLOT)
                    == SamplerType::TEXTURE_BUFFER
            });
        if is_type_buffer {
            ty = SamplerType::TEXTURE_BUFFER;
        } else {
            // nxnative: (NX-075) descriptor decides 1D texture vs texture buffer; wrap x into
            // 16384-texel rows in 2D and record the 1D texel fetch handle.
            wrap_1d = SAMPLE_1D_AS_2D;
        }
    }

    let coords_count = ty.dimensions()? as i32;
    for _ in 0..coords_count {
        sources.push(next_reg_copy(context, &mut ra_index));
    }

    let mut is_1d_to_2d = false;
    if SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D {
        if wrap_1d {
            if let Some(last) = sources.last_mut() {
                let x = *last;
                let c_mask = context.const_i32(0x3fff);
                *last = context.bitwise_and(x, c_mask);
                let c14 = context.const_i32(14);
                let y = context.shift_right_u32(x, c14);
                sources.push(y);
                if let Some(env) = context.env_mut() {
                    env.gpu_accessor.record_texel_fetch_1d(imm);
                }
            }
        } else {
            sources.push(context.const_f32(0.0));
        }

        ty = SamplerType::TEXTURE_2D | (ty & SamplerType::ARRAY);
        is_1d_to_2d = true;
    }

    if let Some(arr_idx) = array_index {
        sources.push(arr_idx);
    }

    let lod_value = if has_lod {
        next_reg_copy(context, &mut rb_index)
    } else {
        context.const_f32(0.0)
    };

    let packed_offs = if has_offset {
        Some(next_reg_copy(context, &mut rb_index))
    } else {
        None
    };

    if has_depth_compare {
        sources.push(next_reg_copy(context, &mut rb_index));
        ty |= SamplerType::SHADOW;
    }

    if (lod_mode == Lod::LZ || lod_mode == Lod::LL || lod_mode == Lod::LLA)
        && !is_multisample
        && ty != SamplerType::TEXTURE_BUFFER
    {
        sources.push(lod_value);
        flags |= TextureFlags::LOD_LEVEL;
    }

    if let Some(offs) = packed_offs {
        for index in 0..coords_count {
            let bit_pos = context.const_i32(index * 4);
            let c4 = context.const_i32(4);
            sources.push(context.bitfield_extract_s32(offs, bit_pos, c4));
        }
        if is_1d_to_2d {
            sources.push(context.const_i32(0));
        }
        flags |= TextureFlags::OFFSET;
    }

    if lod_mode == Lod::LB || lod_mode == Lod::LBA {
        sources.push(lod_value);
        flags |= TextureFlags::LOD_BIAS;
    }

    if is_multisample {
        sources.push(next_reg_copy(context, &mut rb_index));
        ty |= SamplerType::MULTISAMPLE;
    }

    let dest_count = (component_mask as u32).count_ones() as i32;
    let mut dests = Vec::with_capacity(dest_count as usize);
    for i in 0..dest_count {
        if rd_index + i >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        dests.push(context.register_parts(rd_index + i, RegisterType::Gpr));
    }

    let handle = if is_bindless { 0 } else { imm };
    emit_texture_sample(context, ty, flags, handle, component_mask, &dests, &sources);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_texs_inner(
    context: &mut EmitterContext<'_>,
    texs_type: TexsType,
    imm: i32,
    write_mask: i32,
    mut src_a: i32,
    mut src_b: i32,
    dest: i32,
    dest2: i32,
    is_f16: bool,
) -> XlateResult<()> {
    if dest == register_consts::REGISTER_ZERO_INDEX && dest2 == register_consts::REGISTER_ZERO_INDEX
    {
        return Ok(());
    }

    let mut sources = Vec::with_capacity(8);

    let add_texture_offset = |context: &mut EmitterContext<'_>,
                              sources: &mut Vec<OperandId>,
                              src_b: &mut i32,
                              coords_count: i32,
                              stride: i32,
                              size: i32| {
        let packed_offs = next_reg_copy(context, src_b);
        for index in 0..coords_count {
            let pos = context.const_i32(index * stride);
            let sz = context.const_i32(size);
            sources.push(context.bitfield_extract_s32(packed_offs, pos, sz));
        }
    };

    let (mut ty, mut flags);

    match texs_type {
        TexsType::Texs => {
            let texs_op = context.decode_op(InstTexs);
            ty = convert_sampler_type_texs(texs_op.target());
            if ty == SamplerType::NONE {
                context.log("Invalid texture sampler type.");
                return Ok(());
            }
            flags = convert_texture_flags_texs(texs_op.target());

            if ty.contains(SamplerType::ARRAY) {
                let array_index = next_reg_copy(context, &mut src_a);
                sources.push(next_reg_copy(context, &mut src_a));
                sources.push(next_reg_copy(context, &mut src_b));
                sources.push(array_index);

                if ty.contains(SamplerType::SHADOW) {
                    sources.push(next_reg_copy(context, &mut src_b));
                }
                if flags.contains(TextureFlags::LOD_LEVEL) {
                    sources.push(context.const_f32(0.0));
                }
            } else {
                match texs_op.target() {
                    TexsTarget::TEXTURE1_D_LOD_ZERO => {
                        sources.push(next_reg_copy(context, &mut src_a));
                        if SAMPLE_1D_AS_2D {
                            sources.push(context.const_f32(0.0));
                            ty = (ty & !SamplerType::MASK) | SamplerType::TEXTURE_2D;
                        }
                        sources.push(context.const_f32(0.0));
                    }
                    TexsTarget::TEXTURE2_D => {
                        sources.push(next_reg_copy(context, &mut src_a));
                        sources.push(next_reg_copy(context, &mut src_b));
                    }
                    TexsTarget::TEXTURE2_D_LOD_ZERO => {
                        sources.push(next_reg_copy(context, &mut src_a));
                        sources.push(next_reg_copy(context, &mut src_b));
                        sources.push(context.const_f32(0.0));
                    }
                    TexsTarget::TEXTURE2_D_LOD_LEVEL
                    | TexsTarget::TEXTURE2_D_DEPTH_COMPARE
                    | TexsTarget::TEXTURE3_D
                    | TexsTarget::TEXTURE_CUBE => {
                        sources.push(next_reg_copy(context, &mut src_a));
                        sources.push(next_reg_copy(context, &mut src_a));
                        sources.push(next_reg_copy(context, &mut src_b));
                    }
                    TexsTarget::TEXTURE2_D_LOD_ZERO_DEPTH_COMPARE
                    | TexsTarget::TEXTURE3_D_LOD_ZERO => {
                        sources.push(next_reg_copy(context, &mut src_a));
                        sources.push(next_reg_copy(context, &mut src_a));
                        sources.push(next_reg_copy(context, &mut src_b));
                        sources.push(context.const_f32(0.0));
                    }
                    TexsTarget::TEXTURE2_D_LOD_LEVEL_DEPTH_COMPARE
                    | TexsTarget::TEXTURE_CUBE_LOD_LEVEL => {
                        sources.push(next_reg_copy(context, &mut src_a));
                        sources.push(next_reg_copy(context, &mut src_a));
                        sources.push(next_reg_copy(context, &mut src_b));
                        sources.push(next_reg_copy(context, &mut src_b));
                    }
                    _ => {}
                }
            }
        }
        TexsType::Tlds => {
            let tlds_op = context.decode_op(InstTlds);
            ty = convert_sampler_type_tlds(tlds_op.target());
            if ty == SamplerType::NONE {
                context.log("Invalid texel fetch sampler type.");
                return Ok(());
            }
            flags = convert_texture_flags_tlds(tlds_op.target()) | TextureFlags::INT_COORDS;

            if tlds_op.target() == TldsTarget::TEXTURE1_D_LOD_ZERO
                && context.env_mut().is_some_and(|env| {
                    env.gpu_accessor
                        .query_sampler_type(tlds_op.tid_b(), TextureOpMeta::DEFAULT_CBUF_SLOT)
                        == SamplerType::TEXTURE_BUFFER
                })
            {
                ty = SamplerType::TEXTURE_BUFFER;
                flags &= !TextureFlags::LOD_LEVEL;
            }

            match tlds_op.target() {
                TldsTarget::TEXTURE1_D_LOD_ZERO => {
                    sources.push(next_reg_copy(context, &mut src_a));
                    if ty != SamplerType::TEXTURE_BUFFER {
                        if SAMPLE_1D_AS_2D {
                            // nxnative: (NX-076) 1D texture / texture buffer read as 2D at
                            // `(x & 0x3FFF, x >> 14)` and recorded via `record_texel_fetch_1d`.
                            if let Some(last) = sources.last_mut() {
                                let x = *last;
                                let c_mask = context.const_i32(0x3fff);
                                *last = context.bitwise_and(x, c_mask);
                                let c14 = context.const_i32(14);
                                let y = context.shift_right_u32(x, c14);
                                sources.push(y);
                                if let Some(env) = context.env_mut() {
                                    env.gpu_accessor.record_texel_fetch_1d(tlds_op.tid_b());
                                }
                            }
                            ty = (ty & !SamplerType::MASK) | SamplerType::TEXTURE_2D;
                        }
                        sources.push(context.const_f32(0.0));
                    }
                }
                TldsTarget::TEXTURE1_D_LOD_LEVEL => {
                    sources.push(next_reg_copy(context, &mut src_a));
                    if SAMPLE_1D_AS_2D {
                        sources.push(context.const_f32(0.0));
                        ty = (ty & !SamplerType::MASK) | SamplerType::TEXTURE_2D;
                    }
                    sources.push(next_reg_copy(context, &mut src_b));
                }
                TldsTarget::TEXTURE2_D_LOD_ZERO => {
                    sources.push(next_reg_copy(context, &mut src_a));
                    sources.push(next_reg_copy(context, &mut src_b));
                    sources.push(context.const_i32(0));
                }
                TldsTarget::TEXTURE2_D_LOD_ZERO_OFFSET => {
                    sources.push(next_reg_copy(context, &mut src_a));
                    sources.push(next_reg_copy(context, &mut src_a));
                    sources.push(context.const_i32(0));
                }
                TldsTarget::TEXTURE2_D_LOD_ZERO_MULTISAMPLE
                | TldsTarget::TEXTURE2_D_LOD_LEVEL
                | TldsTarget::TEXTURE2_D_LOD_LEVEL_OFFSET => {
                    sources.push(next_reg_copy(context, &mut src_a));
                    sources.push(next_reg_copy(context, &mut src_a));
                    sources.push(next_reg_copy(context, &mut src_b));
                }
                TldsTarget::TEXTURE3_D_LOD_ZERO => {
                    sources.push(next_reg_copy(context, &mut src_a));
                    sources.push(next_reg_copy(context, &mut src_a));
                    sources.push(next_reg_copy(context, &mut src_b));
                    sources.push(context.const_i32(0));
                }
                TldsTarget::TEXTURE2_D_ARRAY_LOD_ZERO => {
                    sources.push(next_reg_copy(context, &mut src_b));
                    sources.push(next_reg_copy(context, &mut src_b));
                    sources.push(next_reg_copy(context, &mut src_a));
                    sources.push(context.const_i32(0));
                }
                _ => {}
            }

            if flags.contains(TextureFlags::OFFSET) {
                let dims = ty.dimensions()? as i32;
                add_texture_offset(context, &mut sources, &mut src_b, dims, 4, 4);
            }
        }
        TexsType::Tld4s => {
            let tld4s_op = context.decode_op(InstTld4s);
            if !(tld4s_op.dc() || tld4s_op.aoffi()) {
                sources.push(next_reg_copy(context, &mut src_a));
                sources.push(next_reg_copy(context, &mut src_b));
            } else {
                sources.push(next_reg_copy(context, &mut src_a));
                sources.push(next_reg_copy(context, &mut src_a));
            }

            ty = SamplerType::TEXTURE_2D;
            flags = TextureFlags::GATHER;

            let depth_compare_index = sources.len();
            if tld4s_op.aoffi() {
                let dims = ty.dimensions()? as i32;
                add_texture_offset(context, &mut sources, &mut src_b, dims, 8, 6);
                flags |= TextureFlags::OFFSET;
            }

            if tld4s_op.dc() {
                let dc_val = next_reg_copy(context, &mut src_b);
                sources.insert(depth_compare_index, dc_val);
                ty |= SamplerType::SHADOW;
            } else {
                sources.push(context.const_i32(i32::from(tld4s_op.tex_comp().raw())));
            }
        }
    }

    let mut rd0 = [context.const_f32(0.0), context.const_f32(0.0)];
    let mut rd1 = [context.const_f32(0.0), context.const_f32(0.0)];

    let lut_row = usize::from(dest2 != register_consts::REGISTER_ZERO_INDEX);
    let component_mask = MASK_LUT[lut_row][(write_mask as usize) & 7];
    let components_count = (component_mask as u32).count_ones() as usize;

    let mut dests = Vec::with_capacity(components_count);
    for i in 0..components_count {
        let high = i >> 1;
        let low = i & 1;

        if is_f16 {
            let loc = context.local();
            if high != 0 {
                rd1[low] = loc;
            } else {
                rd0[low] = loc;
            }
            dests.push(loc);
        } else {
            let mut rd_index = if high != 0 { dest2 } else { dest };
            if rd_index < register_consts::REGISTER_ZERO_INDEX {
                rd_index += low as i32;
            }
            dests.push(context.register_parts(rd_index, RegisterType::Gpr));
        }
    }

    emit_texture_sample(context, ty, flags, imm, component_mask, &dests, &sources);

    if is_f16 {
        let dst0 = context.register_parts(dest, RegisterType::Gpr);
        let p0 = context.pack_half_2x16(rd0[0], rd0[1]);
        context.copy(dst0, p0);
        let dst1 = context.register_parts(dest2, RegisterType::Gpr);
        let p1 = context.pack_half_2x16(rd1[0], rd1[1]);
        context.copy(dst1, p1);
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_tld4_inner(
    context: &mut EmitterContext<'_>,
    dimensions: TexDim,
    component: TexComp,
    imm: i32,
    component_mask: i32,
    mut src_a: i32,
    mut src_b: i32,
    dest: i32,
    offset: TexOffset,
    has_depth_compare: bool,
    is_bindless: bool,
) -> XlateResult<()> {
    if dest == register_consts::REGISTER_ZERO_INDEX {
        return Ok(());
    }

    let is_array = dimensions == TexDim::ARRAY1D
        || dimensions == TexDim::ARRAY2D
        || dimensions == TexDim::ARRAY3D
        || dimensions == TexDim::ARRAY_CUBE;

    let array_index = if is_array {
        Some(next_reg_copy(context, &mut src_a))
    } else {
        None
    };

    let mut sources = Vec::with_capacity(14);
    let mut ty = convert_sampler_type_dim(dimensions)?;
    let mut flags = TextureFlags::GATHER;

    if is_bindless {
        sources.push(next_reg_copy(context, &mut src_b));
        flags |= TextureFlags::BINDLESS;
    }

    let coords_count = ty.dimensions()? as i32;
    for _ in 0..coords_count {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    let is_1d_to_2d = SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D;
    if is_1d_to_2d {
        sources.push(context.const_f32(0.0));
        ty = SamplerType::TEXTURE_2D | (ty & SamplerType::ARRAY);
    }

    if let Some(arr_idx) = array_index {
        sources.push(arr_idx);
    }

    let has_any_offset = offset == TexOffset::AOFFI || offset == TexOffset::PTP;
    let packed_offs = [
        if has_any_offset {
            next_reg_copy(context, &mut src_b)
        } else {
            OperandId::NONE
        },
        if offset == TexOffset::PTP {
            next_reg_copy(context, &mut src_b)
        } else {
            OperandId::NONE
        },
    ];

    if has_depth_compare {
        sources.push(next_reg_copy(context, &mut src_b));
        ty |= SamplerType::SHADOW;
    }

    if has_any_offset {
        let offset_texels_count = if offset == TexOffset::PTP { 4 } else { 1 };
        for index in 0..(coords_count * offset_texels_count) {
            let packed = packed_offs[((index >> 2) & 1) as usize];
            let bit_pos = context.const_i32((index & 3) * 8);
            let c6 = context.const_i32(6);
            sources.push(context.bitfield_extract_s32(packed, bit_pos, c6));
        }

        if is_1d_to_2d {
            for _ in 0..offset_texels_count {
                sources.push(context.const_i32(0));
            }
        }

        flags |= if offset == TexOffset::PTP {
            TextureFlags::OFFSETS
        } else {
            TextureFlags::OFFSET
        };
    }

    if !has_depth_compare {
        sources.push(context.const_i32(i32::from(component.raw())));
    }

    let dest_count = (component_mask as u32).count_ones() as i32;
    let mut dests = Vec::with_capacity(dest_count as usize);
    for i in 0..dest_count {
        if dest + i >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        dests.push(context.register_parts(dest + i, RegisterType::Gpr));
    }

    emit_texture_sample(context, ty, flags, imm, component_mask, &dests, &sources);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_tmml_inner(
    context: &mut EmitterContext<'_>,
    dimensions: TexDim,
    imm: i32,
    component_mask: i32,
    mut src_a: i32,
    mut src_b: i32,
    mut dest: i32,
    is_bindless: bool,
) -> XlateResult<()> {
    if dest == register_consts::REGISTER_ZERO_INDEX {
        return Ok(());
    }

    let mut flags = TextureFlags::NONE;
    let mut sources = Vec::with_capacity(6);

    if is_bindless {
        sources.push(next_reg_copy(context, &mut src_b));
        flags |= TextureFlags::BINDLESS;
    }

    let mut ty = convert_sampler_type_dim(dimensions)?;
    let coords_count = ty.dimensions()? as i32;
    let is_array = dimensions == TexDim::ARRAY1D
        || dimensions == TexDim::ARRAY2D
        || dimensions == TexDim::ARRAY3D
        || dimensions == TexDim::ARRAY_CUBE;

    let array_index = if is_array {
        Some(next_reg_copy(context, &mut src_a))
    } else {
        None
    };

    for _ in 0..coords_count {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    if SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D {
        sources.push(context.const_f32(0.0));
        ty = SamplerType::TEXTURE_2D | (ty & SamplerType::ARRAY);
    }

    if let Some(arr_idx) = array_index {
        sources.push(arr_idx);
    }

    let set_and_binding = if is_bindless {
        SetBindingPair::default()
    } else {
        context.get_texture_or_image_binding(
            Instruction::LOD,
            ty,
            TextureFormat::Unknown,
            flags,
            TextureOpMeta::DEFAULT_CBUF_SLOT,
            imm,
            1,
            false,
        )
    };

    let mut comp_mask = component_mask;
    let mut comp_index = 0i32;
    while comp_mask != 0 {
        if (comp_mask & 1) != 0 {
            let Some(d) = next_dest_reg(context, &mut dest) else {
                break;
            };

            if comp_index >= 2 {
                context.add_comment("Unsupported component z or w found");
                let c0 = context.const_i32(0);
                context.copy(d, c0);
            } else {
                // Component order is inverse of GLSL's.
                let lod_val = context.lod(ty, flags, set_and_binding, comp_index ^ 1, &sources);
                // Unsigned 24.8 with negative LOD clamped to 0.0 (yuzu #10234 / TotK cloud particles).
                let c0 = context.const_f32(0.0);
                let clamped = context.fp_maximum(lod_val, c0);
                let c256 = context.const_f32(256.0);
                let scaled = context.fp_multiply(clamped, c256);
                let fixed_point = context.fp32_convert_to_u32(scaled);
                context.copy(d, fixed_point);
            }
        }
        comp_mask >>= 1;
        comp_index += 1;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_txd_inner(
    context: &mut EmitterContext<'_>,
    dimensions: TexDim,
    imm: i32,
    component_mask: i32,
    mut src_a: i32,
    mut src_b: i32,
    dest: i32,
    has_offset: bool,
    is_bindless: bool,
) -> XlateResult<()> {
    if dest == register_consts::REGISTER_ZERO_INDEX {
        return Ok(());
    }

    let mut flags = TextureFlags::DERIVATIVES;
    let mut sources = Vec::with_capacity(14);

    if is_bindless {
        sources.push(next_reg_copy(context, &mut src_a));
        flags |= TextureFlags::BINDLESS;
    }

    let mut ty = convert_sampler_type_dim(dimensions)?;
    let coords_count = ty.dimensions()? as i32;

    for _ in 0..coords_count {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    let is_1d_to_2d = SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D;
    if is_1d_to_2d {
        sources.push(context.const_f32(0.0));
        ty = SamplerType::TEXTURE_2D | (ty & SamplerType::ARRAY);
    }

    let packed_params = next_reg_copy(context, &mut src_a);
    let is_array = dimensions == TexDim::ARRAY1D
        || dimensions == TexDim::ARRAY2D
        || dimensions == TexDim::ARRAY3D
        || dimensions == TexDim::ARRAY_CUBE;

    if is_array {
        let mask = context.const_i32(0xffff);
        sources.push(context.bitwise_and(packed_params, mask));
    }

    // Derivatives (X and Y).
    for _ in 0..(2 * coords_count) {
        sources.push(next_reg_copy(context, &mut src_b));
        if is_1d_to_2d {
            sources.push(context.const_f32(0.0));
        }
    }

    if has_offset {
        for index in 0..coords_count {
            let pos = context.const_i32(16 + index * 4);
            let c4 = context.const_i32(4);
            sources.push(context.bitfield_extract_s32(packed_params, pos, c4));
        }
        if is_1d_to_2d {
            sources.push(context.const_i32(0));
        }
        flags |= TextureFlags::OFFSET;
    }

    let dest_count = (component_mask as u32).count_ones() as i32;
    let mut dests = Vec::with_capacity(dest_count as usize);
    for i in 0..dest_count {
        if dest + i >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        dests.push(context.register_parts(dest + i, RegisterType::Gpr));
    }

    emit_texture_sample(context, ty, flags, imm, component_mask, &dests, &sources);
    Ok(())
}

fn emit_txq_inner(
    context: &mut EmitterContext<'_>,
    query: TexQuery,
    imm: i32,
    component_mask: i32,
    mut src_a: i32,
    mut dest: i32,
    is_bindless: bool,
) -> XlateResult<()> {
    if dest == register_consts::REGISTER_ZERO_INDEX {
        return Ok(());
    }

    let mut sources = Vec::with_capacity(2);
    if is_bindless {
        sources.push(next_reg_copy(context, &mut src_a));
    }
    sources.push(next_reg_copy(context, &mut src_a));

    let ty = if is_bindless {
        if query == TexQuery::TEX_HEADER_TEXTURE_TYPE {
            SamplerType::TEXTURE_2D | SamplerType::MULTISAMPLE
        } else if (component_mask & 4) != 0 {
            SamplerType::TEXTURE_3D
        } else {
            SamplerType::TEXTURE_2D
        }
    } else if let Some(env) = context.env_mut() {
        env.gpu_accessor
            .query_sampler_type(imm, TextureOpMeta::DEFAULT_CBUF_SLOT)
    } else {
        SamplerType::TEXTURE_2D
    };

    let flags = if is_bindless {
        TextureFlags::BINDLESS
    } else {
        TextureFlags::NONE
    };

    match query {
        TexQuery::TEX_HEADER_DIMENSION => {
            let set_and_binding = if is_bindless {
                SetBindingPair::default()
            } else {
                context.get_texture_or_image_binding(
                    Instruction::TEXTURE_QUERY_SIZE,
                    ty,
                    TextureFormat::Unknown,
                    flags,
                    TextureOpMeta::DEFAULT_CBUF_SLOT,
                    imm,
                    1,
                    false,
                )
            };

            let mut comp_mask = component_mask;
            let mut comp_index = 0i32;
            while comp_mask != 0 {
                if (comp_mask & 1) != 0 {
                    let Some(d) = next_dest_reg(context, &mut dest) else {
                        break;
                    };
                    let sz = context.texture_query_size(
                        ty,
                        flags,
                        set_and_binding,
                        comp_index,
                        &sources,
                    );
                    context.copy(d, sz);
                }
                comp_mask >>= 1;
                comp_index += 1;
            }
        }
        TexQuery::TEX_HEADER_TEXTURE_TYPE => {
            let set_and_binding = if is_bindless {
                SetBindingPair::default()
            } else {
                context.get_texture_or_image_binding(
                    Instruction::TEXTURE_QUERY_SAMPLES,
                    ty,
                    TextureFormat::Unknown,
                    flags,
                    TextureOpMeta::DEFAULT_CBUF_SLOT,
                    imm,
                    1,
                    false,
                )
            };

            if (component_mask & 4) != 0 {
                if (component_mask & 1) != 0 {
                    let _ = next_dest_reg(context, &mut dest);
                }
                if (component_mask & 2) != 0 {
                    let _ = next_dest_reg(context, &mut dest);
                }
                if let Some(d) = next_dest_reg(context, &mut dest) {
                    let samples =
                        context.texture_query_samples(ty, flags, set_and_binding, &sources);
                    context.copy(d, samples);
                }
            }
        }
        other => {
            context.log(&format!(
                "Invalid or unsupported query type \"{}\".",
                other.raw()
            ));
        }
    }

    Ok(())
}

pub fn emit_texture_sample(
    context: &mut EmitterContext<'_>,
    ty: SamplerType,
    flags: TextureFlags,
    handle: i32,
    component_mask: i32,
    dests: &[OperandId],
    sources: &[OperandId],
) {
    let set_and_binding = if flags.contains(TextureFlags::BINDLESS) {
        SetBindingPair::default()
    } else {
        context.get_texture_or_image_binding(
            Instruction::TEXTURE_SAMPLE,
            ty,
            TextureFormat::Unknown,
            flags,
            TextureOpMeta::DEFAULT_CBUF_SLOT,
            handle,
            1,
            false,
        )
    };

    context.texture_sample(ty, flags, set_and_binding, component_mask, dests, sources);
}

pub fn convert_sampler_type_dim(dimensions: TexDim) -> XlateResult<SamplerType> {
    match dimensions {
        TexDim::_1D => Ok(SamplerType::TEXTURE_1D),
        TexDim::ARRAY1D => Ok(SamplerType::TEXTURE_1D | SamplerType::ARRAY),
        TexDim::_2D => Ok(SamplerType::TEXTURE_2D),
        TexDim::ARRAY2D => Ok(SamplerType::TEXTURE_2D | SamplerType::ARRAY),
        TexDim::_3D => Ok(SamplerType::TEXTURE_3D),
        TexDim::ARRAY3D => Ok(SamplerType::TEXTURE_3D | SamplerType::ARRAY),
        TexDim::CUBE => Ok(SamplerType::TEXTURE_CUBE),
        TexDim::ARRAY_CUBE => Ok(SamplerType::TEXTURE_CUBE | SamplerType::ARRAY),
        other => Err(XlateError::Internal(format!(
            "Invalid texture dimensions \"{other:?}\"."
        ))),
    }
}

const fn convert_sampler_type_texs(ty: TexsTarget) -> SamplerType {
    match ty {
        TexsTarget::TEXTURE1_D_LOD_ZERO => SamplerType::TEXTURE_1D,
        TexsTarget::TEXTURE2_D
        | TexsTarget::TEXTURE2_D_LOD_ZERO
        | TexsTarget::TEXTURE2_D_LOD_LEVEL => SamplerType::TEXTURE_2D,
        TexsTarget::TEXTURE2_D_DEPTH_COMPARE
        | TexsTarget::TEXTURE2_D_LOD_LEVEL_DEPTH_COMPARE
        | TexsTarget::TEXTURE2_D_LOD_ZERO_DEPTH_COMPARE => {
            SamplerType::from_bits(SamplerType::TEXTURE_2D.bits() | SamplerType::SHADOW.bits())
        }
        TexsTarget::TEXTURE2_D_ARRAY | TexsTarget::TEXTURE2_D_ARRAY_LOD_ZERO => {
            SamplerType::from_bits(SamplerType::TEXTURE_2D.bits() | SamplerType::ARRAY.bits())
        }
        TexsTarget::TEXTURE2_D_ARRAY_LOD_ZERO_DEPTH_COMPARE => SamplerType::from_bits(
            SamplerType::TEXTURE_2D.bits() | SamplerType::ARRAY.bits() | SamplerType::SHADOW.bits(),
        ),
        TexsTarget::TEXTURE3_D | TexsTarget::TEXTURE3_D_LOD_ZERO => SamplerType::TEXTURE_3D,
        TexsTarget::TEXTURE_CUBE | TexsTarget::TEXTURE_CUBE_LOD_LEVEL => SamplerType::TEXTURE_CUBE,
        _ => SamplerType::NONE,
    }
}

const fn convert_sampler_type_tlds(ty: TldsTarget) -> SamplerType {
    match ty {
        TldsTarget::TEXTURE1_D_LOD_ZERO | TldsTarget::TEXTURE1_D_LOD_LEVEL => {
            SamplerType::TEXTURE_1D
        }
        TldsTarget::TEXTURE2_D_LOD_ZERO
        | TldsTarget::TEXTURE2_D_LOD_ZERO_OFFSET
        | TldsTarget::TEXTURE2_D_LOD_LEVEL
        | TldsTarget::TEXTURE2_D_LOD_LEVEL_OFFSET => SamplerType::TEXTURE_2D,
        TldsTarget::TEXTURE2_D_LOD_ZERO_MULTISAMPLE => {
            SamplerType::from_bits(SamplerType::TEXTURE_2D.bits() | SamplerType::MULTISAMPLE.bits())
        }
        TldsTarget::TEXTURE3_D_LOD_ZERO => SamplerType::TEXTURE_3D,
        TldsTarget::TEXTURE2_D_ARRAY_LOD_ZERO => {
            SamplerType::from_bits(SamplerType::TEXTURE_2D.bits() | SamplerType::ARRAY.bits())
        }
        _ => SamplerType::NONE,
    }
}

const fn convert_texture_flags_texs(ty: TexsTarget) -> TextureFlags {
    match ty {
        TexsTarget::TEXTURE1_D_LOD_ZERO
        | TexsTarget::TEXTURE2_D_LOD_ZERO
        | TexsTarget::TEXTURE2_D_LOD_LEVEL
        | TexsTarget::TEXTURE2_D_LOD_LEVEL_DEPTH_COMPARE
        | TexsTarget::TEXTURE2_D_LOD_ZERO_DEPTH_COMPARE
        | TexsTarget::TEXTURE2_D_ARRAY_LOD_ZERO
        | TexsTarget::TEXTURE2_D_ARRAY_LOD_ZERO_DEPTH_COMPARE
        | TexsTarget::TEXTURE3_D_LOD_ZERO
        | TexsTarget::TEXTURE_CUBE_LOD_LEVEL => TextureFlags::LOD_LEVEL,
        _ => TextureFlags::NONE,
    }
}

const fn convert_texture_flags_tlds(ty: TldsTarget) -> TextureFlags {
    match ty {
        TldsTarget::TEXTURE1_D_LOD_ZERO
        | TldsTarget::TEXTURE1_D_LOD_LEVEL
        | TldsTarget::TEXTURE2_D_LOD_ZERO
        | TldsTarget::TEXTURE2_D_LOD_LEVEL
        | TldsTarget::TEXTURE2_D_LOD_ZERO_MULTISAMPLE
        | TldsTarget::TEXTURE3_D_LOD_ZERO
        | TldsTarget::TEXTURE2_D_ARRAY_LOD_ZERO => TextureFlags::LOD_LEVEL,
        TldsTarget::TEXTURE2_D_LOD_ZERO_OFFSET | TldsTarget::TEXTURE2_D_LOD_LEVEL_OFFSET => {
            TextureFlags(TextureFlags::LOD_LEVEL.bits() | TextureFlags::OFFSET.bits())
        }
        _ => TextureFlags::NONE,
    }
}
