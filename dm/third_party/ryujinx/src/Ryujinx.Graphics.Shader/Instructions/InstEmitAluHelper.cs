using Ryujinx.Graphics.Shader.Decoders;
using Ryujinx.Graphics.Shader.IntermediateRepresentation;
using Ryujinx.Graphics.Shader.Translation;
using System;
using static Ryujinx.Graphics.Shader.Instructions.InstEmitHelper;
using static Ryujinx.Graphics.Shader.IntermediateRepresentation.OperandHelper;

namespace Ryujinx.Graphics.Shader.Instructions
{
    static class InstEmitAluHelper
    {
        // Try to resolve an FP32 operand to its constant 32-bit IEEE representation (handles Const, RZ, and Copy/FPAbs/FPNeg wrappers).
        public static bool TryGetConstF32Bits(Operand v, out int bits)
        {
            for (int depth = 0; depth < 8 && v != null; depth++)
            {
                if (v.Type == OperandType.Constant)
                {
                    bits = v.Value;
                    return true;
                }
                if (v.Type == OperandType.Register &&
                    v.GetRegister() is { Type: RegisterType.Gpr, Index: RegisterConsts.RegisterZeroIndex })
                {
                    bits = 0;
                    return true;
                }
                if (v is { Type: OperandType.LocalVariable, AsgOp: Operation op })
                {
                    if (op.Inst == Instruction.Copy)
                    {
                        v = op.GetSource(0);
                        continue;
                    }
                    if (op.Inst == (Instruction.Absolute | Instruction.FP32) && TryGetConstF32Bits(op.GetSource(0), out int innerAbs))
                    {
                        bits = innerAbs & 0x7fffffff;
                        return true;
                    }
                    if (op.Inst == (Instruction.Negate | Instruction.FP32) && TryGetConstF32Bits(op.GetSource(0), out int innerNeg))
                    {
                        bits = innerNeg ^ int.MinValue;
                        return true;
                    }
                }
                break;
            }
            bits = 0;
            return false;
        }

        private static bool TryGetConstPred(Operand p, out bool value)
        {
            bool invert = false;
            for (int depth = 0; depth < 8 && p != null; depth++)
            {
                if (p.Type == OperandType.Constant)
                {
                    value = (p.Value != 0) ^ invert;
                    return true;
                }
                if (p.Type == OperandType.Register &&
                    p.GetRegister() is { Type: RegisterType.Predicate or RegisterType.UniformPredicate, Index: RegisterConsts.PredicateTrueIndex })
                {
                    value = !invert;
                    return true;
                }
                if (p is { Type: OperandType.LocalVariable, AsgOp: Operation op })
                {
                    if (op.Inst == Instruction.Copy)
                    {
                        p = op.GetSource(0);
                        continue;
                    }
                    if (op.Inst == Instruction.BitwiseNot)
                    {
                        invert = !invert;
                        p = op.GetSource(0);
                        continue;
                    }
                }
                break;
            }
            value = false;
            return false;
        }

        public static bool IsNonZeroConstF32(Operand v) =>
            TryGetConstF32Bits(v, out int bits) && (bits & 0x7fffffff) != 0;

        public static bool IsNonNanConstF32(Operand v) =>
            TryGetConstF32Bits(v, out int bits) && (bits & 0x7fffffff) <= 0x7f800000;

        // A normal non-zero float (|c| >= FLT_MIN) or ±Inf: every denormal has the same ordering against c as 0.0, so FTZ on the other operand is a no-op.
        public static bool IsNormalNonZeroConstF32(Operand v) =>
            TryGetConstF32Bits(v, out int bits) && (bits & 0x7f800000) != 0 && (bits & 0x7fffffff) <= 0x7f800000;

        private static bool TryUnwrapNeg32(Operand operand, out Operand inner)
        {
            if (operand.AsgOp is Operation op && op.Inst == (Instruction.FP32 | Instruction.Negate))
            {
                inner = op.GetSource(0);
                return true;
            }

            inner = null;
            return false;
        }

        public static bool TryUnwrapFlushDenormal(Operand operand, out Operand inner)
        {
            if (operand.AsgOp is Operation sel &&
                sel.Inst == Instruction.ConditionalSelect &&
                sel.GetSource(1).Type == OperandType.Constant &&
                sel.GetSource(1).Value == 0 &&
                sel.GetSource(0).AsgOp is Operation lt &&
                lt.Inst == (Instruction.FP32 | Instruction.CompareLess) &&
                lt.GetSource(1).Type == OperandType.Constant &&
                lt.GetSource(1).Value == 0x00800000 &&
                lt.GetSource(0).AsgOp is Operation abs &&
                abs.Inst == (Instruction.FP32 | Instruction.Absolute) &&
                IsSameFloatOperand(abs.GetSource(0), sel.GetSource(2)))
            {
                inner = sel.GetSource(2);
                return true;
            }

            inner = null;
            return false;
        }

        // True when two float operands provably denote the exact same value (same register/constant/cbuf/SSA local,
        // or identical unary FP Abs/Neg/FTZ wrappers around the same value).
        public static bool IsSameFloatOperand(Operand a, Operand b)
        {
            if (ReferenceEquals(a, b))
            {
                return true;
            }

            if (a.Type == b.Type && a.Type is OperandType.Register or OperandType.Constant or OperandType.ConstantBuffer)
            {
                return a.Value == b.Value;
            }

            if (a.AsgOp is Operation oa && b.AsgOp is Operation ob && oa.Inst == ob.Inst)
            {
                if (oa.Inst is (Instruction.FP32 | Instruction.Absolute) or (Instruction.FP32 | Instruction.Negate)
                            or (Instruction.FP64 | Instruction.Absolute) or (Instruction.FP64 | Instruction.Negate))
                {
                    return IsSameFloatOperand(oa.GetSource(0), ob.GetSource(0));
                }

                if (TryUnwrapFlushDenormal(a, out Operand ua) && TryUnwrapFlushDenormal(b, out Operand ub))
                {
                    return IsSameFloatOperand(ua, ub);
                }
            }

            return false;
        }

        // nxnative: FMNMX and HMNMX2 order -0 below +0 whatever the operand order: min(+0, -0) is -0 and max(+0, -0) is +0.
        // Where both operands are zeros, the minimum is their bits ORed (-0 if either is) and the maximum their bits ANDed (+0 unless both are -0).
        // When either operand is a non-zero constant, bothZero is always false and the signed-zero tie-break is omitted; a constant predicate emits only one side.
        // Identical operands (min/max(x, x) = x) and opposite-sign operands (max(x, -x) = |x|, min(x, -x) = -|x|) fold directly.
        public static Operand FPMinMax(EmitterContext context, Operand isMin, Operand a, Operand b)
        {
            bool hasConstPred = TryGetConstPred(isMin, out bool pickMin);
            if (IsSameFloatOperand(a, b))
            {
                return a;
            }

            Operand oppBase = null;
            if (TryUnwrapNeg32(b, out Operand nb) && IsSameFloatOperand(a, nb))
            {
                oppBase = a;
            }
            else if (TryUnwrapNeg32(a, out Operand na) && IsSameFloatOperand(na, b))
            {
                oppBase = b;
            }

            if (oppBase != null)
            {
                Operand absVal = context.FPAbsolute(oppBase);
                if (hasConstPred)
                {
                    return pickMin ? context.FPNegate(absVal) : absVal;
                }
                return context.ConditionalSelect(isMin, context.FPNegate(absVal), absVal);
            }

            if (IsNonZeroConstF32(a) || IsNonZeroConstF32(b))
            {
                if (hasConstPred)
                {
                    return pickMin ? context.FPMinimum(a, b) : context.FPMaximum(a, b);
                }
                return context.ConditionalSelect(isMin, context.FPMinimum(a, b), context.FPMaximum(a, b));
            }

            Operand or = context.BitwiseOr(a, b);
            Operand bothZero = context.ICompareEqual(context.ShiftLeft(or, Const(1)), Const(0));
            if (hasConstPred)
            {
                return pickMin
                    ? context.ConditionalSelect(bothZero, or, context.FPMinimum(a, b))
                    : context.ConditionalSelect(bothZero, context.BitwiseAnd(a, b), context.FPMaximum(a, b));
            }

            Operand min = context.ConditionalSelect(bothZero, or, context.FPMinimum(a, b));
            Operand max = context.ConditionalSelect(bothZero, context.BitwiseAnd(a, b), context.FPMaximum(a, b));

            return context.ConditionalSelect(isMin, min, max);
        }

        // A float comparison with .FTZ (FSET and FSETP, Maxwell's FCMP): a denormal operand compares as zero, as on NVIDIA.
        public static Operand FlushDenormal(EmitterContext context, Operand v)
        {
            if (v.Type == OperandType.Constant)
            {
                return float.IsSubnormal(v.AsFloat()) ? ConstF(0) : v;
            }

            return context.ConditionalSelect(context.FPCompareLess(context.FPAbsolute(v), ConstF(1.17549435e-38f)), ConstF(0), v);
        }

        // Flush denormals for an FP32 comparison: skip flushing one operand when the other is a normal non-zero constant (|c| >= FLT_MIN or ±Inf),
        // because every denormal compares identically to 0.0 against c under all 16 IEEE/SASS comparison modes.
        public static (Operand A, Operand B) FlushDenormalForCompare(EmitterContext context, Operand a, Operand b, bool ftz)
        {
            if (!ftz || IsSameFloatOperand(a, b))
            {
                return (a, b);
            }
            Operand fa = IsNormalNonZeroConstF32(b) ? a : FlushDenormal(context, a);
            Operand fb = IsNormalNonZeroConstF32(a) ? b : FlushDenormal(context, b);
            return (fa, fb);
        }

        // .FMZ (Direct3D 9 / NVIDIA multiply-zero mode): a product with a zero factor is zero whatever the other factor
        // (0 times Inf or NaN gives 0, not NaN). Shared by Maxwell (FMUL / FFMA / FMUL32I / FFMA32I) and Ampere (AFmul / AFfma).
        public static Operand FPFmzZeroFactor(EmitterContext context, Operand a, Operand b)
        {
            return context.BitwiseOr(context.FPCompareEqual(a, ConstF(0)), context.FPCompareEqual(b, ConstF(0)));
        }

        public static Operand FPApplyFmz(EmitterContext context, bool fmz, Operand a, Operand b, Operand res, Operand zeroProduct)
        {
            return fmz ? context.ConditionalSelect(FPFmzZeroFactor(context, a, b), zeroProduct, res) : res;
        }

        public static long GetIntMin(IDstFmt type)
        {
            return type switch
            {
                IDstFmt.U16 => ushort.MinValue,
                IDstFmt.S16 => short.MinValue,
                IDstFmt.U32 => uint.MinValue,
                IDstFmt.S32 => int.MinValue,
                _ => throw new ArgumentException($"The type \"{type}\" is not a supported integer type."),
            };
        }

        public static long GetIntMax(IDstFmt type)
        {
            return type switch
            {
                IDstFmt.U16 => ushort.MaxValue,
                IDstFmt.S16 => short.MaxValue,
                IDstFmt.U32 => uint.MaxValue,
                IDstFmt.S32 => int.MaxValue,
                _ => throw new ArgumentException($"The type \"{type}\" is not a supported integer type."),
            };
        }

        public static long GetIntMin(ISrcDstFmt type)
        {
            return type switch
            {
                ISrcDstFmt.U8 => byte.MinValue,
                ISrcDstFmt.S8 => sbyte.MinValue,
                ISrcDstFmt.U16 => ushort.MinValue,
                ISrcDstFmt.S16 => short.MinValue,
                ISrcDstFmt.U32 => uint.MinValue,
                ISrcDstFmt.S32 => int.MinValue,
                _ => throw new ArgumentException($"The type \"{type}\" is not a supported integer type."),
            };
        }

        public static long GetIntMax(ISrcDstFmt type)
        {
            return type switch
            {
                ISrcDstFmt.U8 => byte.MaxValue,
                ISrcDstFmt.S8 => sbyte.MaxValue,
                ISrcDstFmt.U16 => ushort.MaxValue,
                ISrcDstFmt.S16 => short.MaxValue,
                ISrcDstFmt.U32 => uint.MaxValue,
                ISrcDstFmt.S32 => int.MaxValue,
                _ => throw new ArgumentException($"The type \"{type}\" is not a supported integer type."),
            };
        }

        public static Operand GetPredLogicalOp(EmitterContext context, BoolOp logicOp, Operand input, Operand pred)
        {
            return logicOp switch
            {
                BoolOp.And => context.BitwiseAnd(input, pred),
                BoolOp.Or => context.BitwiseOr(input, pred),
                BoolOp.Xor => context.BitwiseExclusiveOr(input, pred),
                _ => input,
            };
        }

        public static Operand Extend(EmitterContext context, Operand src, VectorSelect type)
        {
            return type switch
            {
                VectorSelect.U8B0 => ZeroExtendTo32(context, context.ShiftRightU32(src, Const(0)), 8),
                VectorSelect.U8B1 => ZeroExtendTo32(context, context.ShiftRightU32(src, Const(8)), 8),
                VectorSelect.U8B2 => ZeroExtendTo32(context, context.ShiftRightU32(src, Const(16)), 8),
                VectorSelect.U8B3 => ZeroExtendTo32(context, context.ShiftRightU32(src, Const(24)), 8),
                VectorSelect.U16H0 => ZeroExtendTo32(context, context.ShiftRightU32(src, Const(0)), 16),
                VectorSelect.U16H1 => ZeroExtendTo32(context, context.ShiftRightU32(src, Const(16)), 16),
                VectorSelect.S8B0 => SignExtendTo32(context, context.ShiftRightU32(src, Const(0)), 8),
                VectorSelect.S8B1 => SignExtendTo32(context, context.ShiftRightU32(src, Const(8)), 8),
                VectorSelect.S8B2 => SignExtendTo32(context, context.ShiftRightU32(src, Const(16)), 8),
                VectorSelect.S8B3 => SignExtendTo32(context, context.ShiftRightU32(src, Const(24)), 8),
                VectorSelect.S16H0 => SignExtendTo32(context, context.ShiftRightU32(src, Const(0)), 16),
                VectorSelect.S16H1 => SignExtendTo32(context, context.ShiftRightU32(src, Const(16)), 16),
                _ => src,
            };
        }

        public static void SetZnFlags(EmitterContext context, Operand dest, bool setCC, bool extended = false)
        {
            if (!setCC)
            {
                return;
            }

            if (extended)
            {
                // When the operation is extended, it means we are doing
                // the operation on a long word with any number of bits,
                // so we need to AND the zero flag from result with the
                // previous result when extended is specified, to ensure
                // we have ZF set only if all words are zero, and not just
                // the last one.
                Operand oldZF = GetZF();

                Operand res = context.BitwiseAnd(context.ICompareEqual(dest, Const(0)), oldZF);

                context.Copy(GetZF(), res);
            }
            else
            {
                context.Copy(GetZF(), context.ICompareEqual(dest, Const(0)));
            }

            context.Copy(GetNF(), context.ICompareLess(dest, Const(0)));
        }

        public static void SetFPZnFlags(EmitterContext context, Operand dest, bool setCC, Instruction fpType = Instruction.FP32)
        {
            if (setCC)
            {
                Operand zero = ConstF(0);

                if (fpType == Instruction.FP64)
                {
                    zero = context.FP32ConvertToFP64(zero);
                }

                context.Copy(GetZF(), context.FPCompareEqual(dest, zero, fpType));
                context.Copy(GetNF(), context.FPCompareLess(dest, zero, fpType));
            }
        }

        public static (Operand, Operand) NegateLong(EmitterContext context, Operand low, Operand high)
        {
            low = context.BitwiseNot(low);
            high = context.BitwiseNot(high);
            low = AddWithCarry(context, low, Const(1), out Operand carryOut);
            high = context.IAdd(high, carryOut);
            return (low, high);
        }

        public static Operand AddWithCarry(EmitterContext context, Operand lhs, Operand rhs, out Operand carryOut)
        {
            Operand result = context.IAdd(lhs, rhs);

            // C = Rd < Rn
            carryOut = context.INegate(context.ICompareLessUnsigned(result, lhs));

            return result;
        }
    }
}
