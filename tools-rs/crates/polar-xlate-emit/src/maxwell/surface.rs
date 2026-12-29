// SPDX-License-Identifier: MIT
//! Maxwell surface/image instruction emitters (`SUATOM*`, `SULD*`, `SURED*`, `SUST*`).
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Instructions/InstEmitSurface.cs`.
//!
//! Includes all 3 Polar `nxnative:` patches:
//! - `NX-072`: Metal 64-bit unsigned max/min image atomics (`SURED.D.2D.MAX.U64` / `MIN.U64`)
//! - `NX-073`: non-c2 `cbuf_slot` propagation in `emit_suatom` (NVN2 uniform-buffer image handles)
//! - `NX-074`: non-c2 `cbuf_slot` propagation in `emit_sured` (NVN2 uniform-buffer image handles)

use polar_xlate_decoders::inst_decoders::{
    CacheOpLd, CacheOpSt, Clamp, InstSuatom, InstSuatomB, InstSuatomB2, InstSuatomCas,
    InstSuatomCasB, InstSuld, InstSuldB, InstSuldD, InstSuldDB, InstSured, InstSuredB, InstSust,
    InstSustB, InstSustD, InstSustDB, RedOp, SuDim, SuRgba, SuSize, SuatomOp, SuatomSize,
};
use polar_xlate_ir::{
    register_consts, Instruction, OperandId, RegisterType, SamplerType, SetBindingPair,
    ShaderProperties, TextureFlags, TextureFormat, TextureOpMeta, TranslationFlags, XlateError,
    XlateResult,
};

use super::core::{get_src_reg, sign_extend_to_32, zero_extend_to_32, SAMPLE_1D_AS_2D};
use crate::EmitterContext;

pub fn emit_suatom_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuatomB);
    emit_suatom_inner(
        context,
        op.dim(),
        op.clamp(),
        op.op(),
        op.size(),
        0,
        op.src_a(),
        op.src_b(),
        op.src_c(),
        op.dest(),
        op.ba(),
        true,
        false,
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_suatom(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuatom);
    emit_suatom_inner(
        context,
        op.dim(),
        op.clamp(),
        op.op(),
        op.size(),
        op.tid_b(),
        op.src_a(),
        op.src_b(),
        0,
        op.dest(),
        op.ba(),
        false,
        false,
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_suatom_b2(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuatomB2);
    emit_suatom_inner(
        context,
        op.dim(),
        op.clamp(),
        op.op(),
        op.size(),
        0,
        op.src_a(),
        op.src_b(),
        op.src_c(),
        op.dest(),
        op.ba(),
        true,
        false,
        op.dest_pred() != register_consts::PREDICATE_TRUE_INDEX,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_suatom_cas_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuatomCasB);
    emit_suatom_inner(
        context,
        op.dim(),
        op.clamp(),
        SuatomOp::from_u8(0),
        op.size(),
        0,
        op.src_a(),
        op.src_b(),
        op.src_c(),
        op.dest(),
        op.ba(),
        true,
        true,
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_suatom_cas(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuatomCas);
    emit_suatom_inner(
        context,
        op.dim(),
        op.clamp(),
        SuatomOp::from_u8(0),
        op.size(),
        op.tid_b(),
        op.src_a(),
        op.src_b(),
        0,
        op.dest(),
        op.ba(),
        false,
        true,
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_suld_db(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuldDB);
    emit_suld_inner(
        context,
        op.cache_op(),
        op.dim(),
        op.size(),
        0,
        SuRgba::from_u8(0),
        op.src_a(),
        op.dest(),
        op.src_c(),
        false,
        op.ba(),
        true,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_suld_d(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuldD);
    emit_suld_inner(
        context,
        op.cache_op(),
        op.dim(),
        op.size(),
        op.tid_b(),
        SuRgba::from_u8(0),
        op.src_a(),
        op.dest(),
        0,
        false,
        op.ba(),
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_suld_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuldB);
    emit_suld_inner(
        context,
        op.cache_op(),
        op.dim(),
        SuSize::from_u8(0),
        0,
        op.rgba(),
        op.src_a(),
        op.dest(),
        op.src_c(),
        true,
        false,
        true,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_suld(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuld);
    emit_suld_inner(
        context,
        op.cache_op(),
        op.dim(),
        SuSize::from_u8(0),
        op.tid_b(),
        op.rgba(),
        op.src_a(),
        op.dest(),
        0,
        true,
        false,
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_sured_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSuredB);
    emit_sured_inner(
        context,
        op.dim(),
        op.clamp(),
        op.op(),
        op.size(),
        0,
        op.src_a(),
        op.dest(),
        op.src_c(),
        op.ba(),
        true,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_sured(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSured);
    emit_sured_inner(
        context,
        op.dim(),
        op.clamp(),
        op.op(),
        op.size(),
        op.tid_b(),
        op.src_a(),
        op.dest(),
        0,
        op.ba(),
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_sust_db(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSustDB);
    emit_sust_inner(
        context,
        op.cache_op(),
        op.dim(),
        op.size(),
        0,
        SuRgba::from_u8(0),
        op.src_a(),
        op.dest(),
        op.src_c(),
        false,
        op.ba(),
        true,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_sust_d(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSustD);
    emit_sust_inner(
        context,
        op.cache_op(),
        op.dim(),
        op.size(),
        op.tid_b(),
        SuRgba::from_u8(0),
        op.src_a(),
        op.dest(),
        0,
        false,
        op.ba(),
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_sust_b(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSustB);
    emit_sust_inner(
        context,
        op.cache_op(),
        op.dim(),
        SuSize::from_u8(0),
        0,
        op.rgba(),
        op.src_a(),
        op.dest(),
        op.src_c(),
        true,
        false,
        true,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
    )
}

pub fn emit_sust(context: &mut EmitterContext<'_>) -> XlateResult<()> {
    let op = context.decode_op(InstSust);
    emit_sust_inner(
        context,
        op.cache_op(),
        op.dim(),
        SuSize::from_u8(0),
        op.tid_b(),
        op.rgba(),
        op.src_a(),
        op.dest(),
        0,
        true,
        false,
        false,
        TextureOpMeta::DEFAULT_CBUF_SLOT,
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

/// Shared Maxwell (`SUATOM*`) and Ampere (`ASuatom`) image atomic emitter.
///
/// Includes `NX-072` (Metal 64-bit U64 max/min) and `NX-073` (`cbuf_slot` bank propagation).
#[allow(clippy::too_many_arguments)]
pub fn emit_suatom_inner(
    context: &mut EmitterContext<'_>,
    dimensions: SuDim,
    clamp: Clamp,
    atomic_op: SuatomOp,
    size: SuatomSize,
    imm: i32,
    mut src_a: i32,
    mut src_b: i32,
    src_c: i32,
    dest: i32,
    byte_address: bool,
    is_bindless: bool,
    compare_and_swap: bool,
    has_predicate_result: bool,
    cbuf_slot: i32,
) -> XlateResult<()> {
    let metal_atomics = context.env().is_some_and(|env| {
        env.options
            .flags
            .contains(TranslationFlags::METAL_IMAGE_ATOMICS)
    });

    // nxnative: (NX-072) 64-bit unsigned max / min with discarded result maps to Metal's
    // 64-bit texture atomics (RG32Uint). All other 64-bit forms stay refused.
    let wide = metal_atomics && size == SuatomSize::U64;
    if wide
        && (compare_and_swap
            || has_predicate_result
            || dest != register_consts::REGISTER_ZERO_INDEX
            || !(atomic_op == SuatomOp::MAX || atomic_op == SuatomOp::MIN)
            || is_bindless
            || !(dimensions == SuDim::_2D
                || dimensions == SuDim::_2D_ARRAY
                || dimensions == SuDim::_3D))
    {
        return Err(XlateError::UnsupportedOpcode(format!(
            "Metal 64-bit image atomics: only a 2D / 2D-array / 3D U64 max or min with no result ({atomic_op:?}, {dimensions:?})."
        )));
    }
    if metal_atomics
        && !wide
        && !(size == SuatomSize::U32 || size == SuatomSize::S32 || size == SuatomSize::SD32)
    {
        return Err(XlateError::UnsupportedOpcode(
            "Metal image atomics require a 32-bit integer source size.".to_owned(),
        ));
    }

    let mut ty = convert_sampler_type(dimensions);
    if ty == SamplerType::NONE {
        context.log("Invalid image atomic sampler type.");
        return Ok(());
    }

    let d = context.register_parts(dest, RegisterType::Gpr);
    let mut sources = Vec::with_capacity(8);

    if is_bindless {
        let rc = get_src_reg(context, src_c, false);
        sources.push(context.copy_to_local(rc));
    }

    let coords_count = ty.dimensions()?;
    for _ in 0..coords_count {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    if SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D {
        sources.push(context.const_i32(0));
        ty = (ty & !SamplerType::MASK) | SamplerType::TEXTURE_2D;
    }

    if ty.contains(SamplerType::ARRAY) {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    if byte_address {
        let x_index = usize::from(is_bindless);
        let shift = context.const_i32(get_suatom_component_size_log2(size));
        sources[x_index] = context.shift_right_s32(sources[x_index], shift);
    }

    let format = if size == SuatomSize::SD32 || size == SuatomSize::SD64 {
        if is_bindless {
            TextureFormat::Unknown
        } else if let Some(env) = context.env_mut() {
            ShaderProperties::get_texture_format_atomic(
                env.gpu_accessor,
                imm,
                TextureOpMeta::DEFAULT_CBUF_SLOT,
                metal_atomics,
            )?
        } else {
            TextureFormat::R32Sint
        }
    } else {
        get_suatom_texture_format(size)
    };

    if compare_and_swap {
        sources.push(next_reg_copy(context, &mut src_b));
    }
    sources.push(next_reg_copy(context, &mut src_b));
    if wide {
        sources.push(next_reg_copy(context, &mut src_b));
    }

    let mut flags = (if compare_and_swap {
        TextureFlags::CAS
    } else {
        get_atomic_op_flags(atomic_op)
    }) | TextureFlags(u32::from(clamp.raw()) << 20);

    if metal_atomics {
        flags |= TextureFlags::ATOMIC_METAL;
    }
    if dest == register_consts::REGISTER_ZERO_INDEX && !compare_and_swap && !has_predicate_result {
        flags |= TextureFlags::ATOMIC_DISCARD_RESULT;
    }
    if has_predicate_result {
        flags |= TextureFlags::ATOMIC_PREDICATE_RESULT;
    }
    if is_bindless {
        flags |= TextureFlags::BINDLESS;
    }

    // nxnative: (NX-073) pass the handle's bank (`cbuf_slot`) as SULD / SUST do.
    let set_and_binding = if is_bindless {
        SetBindingPair::default()
    } else {
        context.get_texture_or_image_binding(
            Instruction::IMAGE_ATOMIC,
            ty,
            format,
            flags,
            cbuf_slot,
            imm,
            1,
            false,
        )
    };

    let res = context.image_atomic(ty, format, flags, set_and_binding, &sources);
    context.copy(d, res);
    Ok(())
}

/// Shared Maxwell (`SULD*`) and Ampere (`ASuld`) image load emitter.
#[allow(clippy::too_many_arguments)]
pub fn emit_suld_inner(
    context: &mut EmitterContext<'_>,
    cache_op: CacheOpLd,
    dimensions: SuDim,
    size: SuSize,
    imm: i32,
    component_mask: SuRgba,
    mut src_a: i32,
    src_b: i32,
    src_c: i32,
    use_components: bool,
    byte_address: bool,
    is_bindless: bool,
    cbuf_slot: i32,
) -> XlateResult<()> {
    if src_b == register_consts::REGISTER_ZERO_INDEX {
        return Ok(());
    }

    let mut ty = convert_sampler_type(dimensions);
    if ty == SamplerType::NONE {
        context.log("Invalid image store sampler type.");
        return Ok(());
    }

    let mut sources = Vec::with_capacity(6);
    if is_bindless {
        let rc = context.register_parts(src_c, RegisterType::Gpr);
        sources.push(context.copy_to_local(rc));
    }

    let coords_count = ty.dimensions()?;
    for _ in 0..coords_count {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    if SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D {
        sources.push(context.const_i32(0));
        ty = (ty & !SamplerType::MASK) | SamplerType::TEXTURE_2D;
    }

    if ty.contains(SamplerType::ARRAY) {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    let handle = imm;
    let mut flags = if is_bindless {
        TextureFlags::BINDLESS
    } else {
        TextureFlags::NONE
    };
    if cache_op == CacheOpLd::CG {
        flags |= TextureFlags::COHERENT;
    }

    if use_components {
        let count = component_mask.raw().count_ones() as i32;
        let mut dests = Vec::with_capacity(count as usize);
        for i in 0..count {
            if src_b + i >= register_consts::REGISTER_ZERO_INDEX {
                break;
            }
            dests.push(context.register_parts(src_b + i, RegisterType::Gpr));
        }

        let format = if is_bindless {
            TextureFormat::Unknown
        } else if let Some(env) = context.env_mut() {
            ShaderProperties::get_texture_format(
                env.gpu_accessor,
                handle,
                TextureOpMeta::DEFAULT_CBUF_SLOT,
            )
        } else {
            TextureFormat::Unknown
        };

        let set_and_binding = if is_bindless {
            SetBindingPair::default()
        } else {
            context.get_texture_or_image_binding(
                Instruction::IMAGE_LOAD,
                ty,
                format,
                flags,
                cbuf_slot,
                handle,
                1,
                false,
            )
        };

        context.image_load(
            ty,
            format,
            flags,
            set_and_binding,
            i32::from(component_mask.raw()),
            &dests,
            &sources,
        );
    } else {
        if byte_address {
            let x_index = usize::from(is_bindless);
            let shift = context.const_i32(get_susize_component_size_log2(size));
            sources[x_index] = context.shift_right_s32(sources[x_index], shift);
        }

        let components = get_susize_components(size);
        let comp_mask = (1i32 << (components as u32)) - 1;
        let mut dests = Vec::with_capacity(components as usize);
        for i in 0..components {
            if src_b + i >= register_consts::REGISTER_ZERO_INDEX {
                break;
            }
            dests.push(context.register_parts(src_b + i, RegisterType::Gpr));
        }

        let format = get_susize_texture_format(size);
        let set_and_binding = if is_bindless {
            SetBindingPair::default()
        } else {
            context.get_texture_or_image_binding(
                Instruction::IMAGE_LOAD,
                ty,
                format,
                flags,
                cbuf_slot,
                handle,
                1,
                false,
            )
        };

        context.image_load(
            ty,
            format,
            flags,
            set_and_binding,
            comp_mask,
            &dests,
            &sources,
        );

        if let Some(&d0) = dests.first() {
            match size {
                SuSize::U8 => {
                    let v = zero_extend_to_32(context, d0, 8);
                    context.copy(d0, v);
                }
                SuSize::U16 => {
                    let v = zero_extend_to_32(context, d0, 16);
                    context.copy(d0, v);
                }
                SuSize::S8 => {
                    let v = sign_extend_to_32(context, d0, 8);
                    context.copy(d0, v);
                }
                SuSize::S16 => {
                    let v = sign_extend_to_32(context, d0, 16);
                    context.copy(d0, v);
                }
                _ => {}
            }
        }
    }

    Ok(())
}

/// Shared Maxwell (`SURED*`) and Ampere (`ASured`) image reduction emitter.
///
/// Includes `NX-074` (`cbuf_slot` bank propagation).
#[allow(clippy::too_many_arguments)]
pub fn emit_sured_inner(
    context: &mut EmitterContext<'_>,
    dimensions: SuDim,
    clamp: Clamp,
    atomic_op: RedOp,
    size: SuatomSize,
    imm: i32,
    mut src_a: i32,
    mut src_b: i32,
    src_c: i32,
    byte_address: bool,
    is_bindless: bool,
    cbuf_slot: i32,
) -> XlateResult<()> {
    let metal_atomics = context.env().is_some_and(|env| {
        env.options
            .flags
            .contains(TranslationFlags::METAL_IMAGE_ATOMICS)
    });
    if metal_atomics
        && !(size == SuatomSize::U32 || size == SuatomSize::S32 || size == SuatomSize::SD32)
    {
        return Err(XlateError::UnsupportedOpcode(
            "Metal image atomics require a 32-bit integer source size.".to_owned(),
        ));
    }

    let mut ty = convert_sampler_type(dimensions);
    if ty == SamplerType::NONE {
        context.log("Invalid image reduction sampler type.");
        return Ok(());
    }

    let mut sources = Vec::with_capacity(7);
    if is_bindless {
        let rc = get_src_reg(context, src_c, false);
        sources.push(context.copy_to_local(rc));
    }

    let coords_count = ty.dimensions()?;
    for _ in 0..coords_count {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    if SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D {
        sources.push(context.const_i32(0));
        ty = (ty & !SamplerType::MASK) | SamplerType::TEXTURE_2D;
    }

    if ty.contains(SamplerType::ARRAY) {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    if byte_address {
        let x_index = usize::from(is_bindless);
        let shift = context.const_i32(get_suatom_component_size_log2(size));
        sources[x_index] = context.shift_right_s32(sources[x_index], shift);
    }

    let format = if size == SuatomSize::SD32 || size == SuatomSize::SD64 {
        if is_bindless {
            TextureFormat::Unknown
        } else if let Some(env) = context.env_mut() {
            ShaderProperties::get_texture_format_atomic(
                env.gpu_accessor,
                imm,
                TextureOpMeta::DEFAULT_CBUF_SLOT,
                metal_atomics,
            )?
        } else {
            TextureFormat::R32Sint
        }
    } else {
        get_suatom_texture_format(size)
    };

    sources.push(next_reg_copy(context, &mut src_b));

    let mut flags = get_atomic_op_flags(SuatomOp::from_u8(atomic_op.raw()))
        | TextureFlags(u32::from(clamp.raw()) << 20)
        | TextureFlags::ATOMIC_DISCARD_RESULT;
    if metal_atomics {
        flags |= TextureFlags::ATOMIC_METAL;
    }
    if is_bindless {
        flags |= TextureFlags::BINDLESS;
    }

    // nxnative: (NX-074) pass the handle's bank (`cbuf_slot`) as SULD / SUST do.
    let set_and_binding = if is_bindless {
        SetBindingPair::default()
    } else {
        context.get_texture_or_image_binding(
            Instruction::IMAGE_ATOMIC,
            ty,
            format,
            flags,
            cbuf_slot,
            imm,
            1,
            false,
        )
    };

    context.image_atomic(ty, format, flags, set_and_binding, &sources);
    Ok(())
}

/// Shared Maxwell (`SUST*`) and Ampere (`ASust`) image store emitter.
#[allow(clippy::too_many_arguments)]
pub fn emit_sust_inner(
    context: &mut EmitterContext<'_>,
    cache_op: CacheOpSt,
    dimensions: SuDim,
    size: SuSize,
    imm: i32,
    component_mask: SuRgba,
    mut src_a: i32,
    mut src_b: i32,
    src_c: i32,
    use_components: bool,
    byte_address: bool,
    is_bindless: bool,
    cbuf_slot: i32,
) -> XlateResult<()> {
    let mut ty = convert_sampler_type(dimensions);
    if ty == SamplerType::NONE {
        context.log("Invalid image store sampler type.");
        return Ok(());
    }

    let mut sources = Vec::with_capacity(9);
    if is_bindless {
        let rc = context.register_parts(src_c, RegisterType::Gpr);
        sources.push(context.copy_to_local(rc));
    }

    let coords_count = ty.dimensions()?;
    for _ in 0..coords_count {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    if SAMPLE_1D_AS_2D && (ty & SamplerType::MASK) == SamplerType::TEXTURE_1D {
        sources.push(context.const_i32(0));
        ty = (ty & !SamplerType::MASK) | SamplerType::TEXTURE_2D;
    }

    if ty.contains(SamplerType::ARRAY) {
        sources.push(next_reg_copy(context, &mut src_a));
    }

    let format = if use_components {
        let mut comp_mask = component_mask.raw();
        while comp_mask != 0 {
            if (comp_mask & 1) != 0 {
                sources.push(next_reg_copy(context, &mut src_b));
            }
            comp_mask >>= 1;
        }

        if is_bindless {
            TextureFormat::Unknown
        } else if let Some(env) = context.env_mut() {
            ShaderProperties::get_texture_format(
                env.gpu_accessor,
                imm,
                TextureOpMeta::DEFAULT_CBUF_SLOT,
            )
        } else {
            TextureFormat::Unknown
        }
    } else {
        if byte_address {
            let x_index = usize::from(is_bindless);
            let shift = context.const_i32(get_susize_component_size_log2(size));
            sources[x_index] = context.shift_right_s32(sources[x_index], shift);
        }

        let components = get_susize_components(size);
        for _ in 0..components {
            sources.push(next_reg_copy(context, &mut src_b));
        }

        get_susize_texture_format(size)
    };

    let handle = imm;
    let mut flags = if is_bindless {
        TextureFlags::BINDLESS
    } else {
        TextureFlags::NONE
    };
    if cache_op == CacheOpSt::CG {
        flags |= TextureFlags::COHERENT;
    }

    let set_and_binding = if is_bindless {
        SetBindingPair::default()
    } else {
        context.get_texture_or_image_binding(
            Instruction::IMAGE_STORE,
            ty,
            format,
            flags,
            cbuf_slot,
            handle,
            1,
            false,
        )
    };

    context.image_store(ty, format, flags, set_and_binding, &sources);
    Ok(())
}

#[inline]
const fn get_suatom_component_size_log2(size: SuatomSize) -> i32 {
    match size {
        SuatomSize::U64 | SuatomSize::S64 | SuatomSize::SD64 => 3,
        _ => 2,
    }
}

#[inline]
const fn get_suatom_texture_format(size: SuatomSize) -> TextureFormat {
    match size {
        SuatomSize::U32 | SuatomSize::SD32 => TextureFormat::R32Uint,
        SuatomSize::S32 => TextureFormat::R32Sint,
        SuatomSize::U64 | SuatomSize::S64 | SuatomSize::SD64 => TextureFormat::R32G32Uint,
        SuatomSize::F32_FTZ_RN => TextureFormat::R32Float,
        SuatomSize::F16X2_FTZ_RN => TextureFormat::R16G16Float,
        _ => TextureFormat::R32Uint,
    }
}

#[inline]
const fn get_atomic_op_flags(op: SuatomOp) -> TextureFlags {
    match op {
        SuatomOp::ADD => TextureFlags::ADD,
        SuatomOp::MIN => TextureFlags::MINIMUM,
        SuatomOp::MAX => TextureFlags::MAXIMUM,
        SuatomOp::INC => TextureFlags::INCREMENT,
        SuatomOp::DEC => TextureFlags::DECREMENT,
        SuatomOp::AND => TextureFlags::BITWISE_AND,
        SuatomOp::OR => TextureFlags::BITWISE_OR,
        SuatomOp::XOR => TextureFlags::BITWISE_XOR,
        SuatomOp::EXCH => TextureFlags::SWAP,
        _ => TextureFlags::ADD,
    }
}

#[inline]
const fn get_susize_components(size: SuSize) -> i32 {
    match size {
        SuSize::B64 => 2,
        SuSize::B128 | SuSize::UB128 => 4,
        _ => 1,
    }
}

#[inline]
const fn get_susize_component_size_log2(size: SuSize) -> i32 {
    match size {
        SuSize::U8 | SuSize::S8 => 0,
        SuSize::U16 | SuSize::S16 => 1,
        SuSize::B32 => 2,
        SuSize::B64 => 3,
        SuSize::B128 | SuSize::UB128 => 4,
        _ => 2,
    }
}

#[inline]
const fn get_susize_texture_format(size: SuSize) -> TextureFormat {
    match size {
        SuSize::U8 => TextureFormat::R8Uint,
        SuSize::S8 => TextureFormat::R8Sint,
        SuSize::U16 => TextureFormat::R16Uint,
        SuSize::S16 => TextureFormat::R16Sint,
        SuSize::B32 => TextureFormat::R32Uint,
        SuSize::B64 => TextureFormat::R32G32Uint,
        SuSize::B128 | SuSize::UB128 => TextureFormat::R32G32B32A32Uint,
        _ => TextureFormat::R32Uint,
    }
}

#[inline]
pub const fn convert_sampler_type(target: SuDim) -> SamplerType {
    match target {
        SuDim::_1D => SamplerType::TEXTURE_1D,
        SuDim::_1D_BUFFER => SamplerType::TEXTURE_BUFFER,
        SuDim::_1D_ARRAY => {
            SamplerType::from_bits(SamplerType::TEXTURE_1D.bits() | SamplerType::ARRAY.bits())
        }
        SuDim::_2D => SamplerType::TEXTURE_2D,
        SuDim::_2D_ARRAY => {
            SamplerType::from_bits(SamplerType::TEXTURE_2D.bits() | SamplerType::ARRAY.bits())
        }
        SuDim::_3D => SamplerType::TEXTURE_3D,
        _ => SamplerType::NONE,
    }
}
