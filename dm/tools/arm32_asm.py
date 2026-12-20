"""Assemble the ARM instructions arm32_thumb.py hands to arm32_xlate, without clang.

The Thumb normalizer (arm32_thumb.py) writes each normalized instruction as an
ARM assembly line, and the AOT translator takes ARM machine words. This module
encodes them (the subset the Thumb normalizer emits, from Thumb-1 and Thumb-2
instructions), so the pack needs no assembler program - the phone's in-process
packer cannot start one.

assemble(line) -> the ARM word, or raises ValueError for a line it does not
know (the pack then says so instead of translating wrong code). Every line is
checked against clang in dm/tools/tests/test_arm32_asm.py where clang exists.
"""
import re

REG = dict(sp=13, lr=14, pc=15, ip=12, fp=11, sl=10, sb=9, **{f'r{i}': i for i in range(16)})
CONDS = dict(eq=0, ne=1, hs=2, cs=2, lo=3, cc=3, mi=4, pl=5, vs=6, vc=7, hi=8, ls=9, ge=10, lt=11, gt=12, le=13, al=14)
# data-processing opcodes (ARM ARM A5.2): the mnemonic's base and whether it writes a register
DP = {'and': 0, 'eor': 1, 'sub': 2, 'rsb': 3, 'add': 4, 'adc': 5, 'sbc': 6, 'rsc': 7, 'tst': 8, 'teq': 9,
      'cmp': 10, 'cmn': 11, 'orr': 12, 'mov': 13, 'bic': 14, 'mvn': 15}
DP_NO_RD = {'tst', 'teq', 'cmp', 'cmn'}   # Rd is 0 in the encoding, and S is always set
SHIFT = dict(lsl=0, lsr=1, asr=2, ror=3)


def num(s):
    return int(s.strip().lstrip('#'), 0)


def core_reg(s):
    s = s.strip().lower()
    if s in REG: return REG[s]
    raise ValueError(f'{s}: not a core register')


def sreg(s):
    """(field, extra bit) of a single-precision VFP register: Sd is encoded as the double
    register Sd >> 1 with its low bit in D / N / M (ARM ARM A2.5)"""
    m = re.fullmatch(r's(\d+)', s.strip().lower())
    if not m or int(m.group(1)) > 31: raise ValueError(f'{s}: not a VFP single register')
    n = int(m.group(1)); return n >> 1, n & 1


def dreg(s):
    """(field, extra bit) of a double-precision VFP register"""
    m = re.fullmatch(r'd(\d+)', s.strip().lower())
    if not m or int(m.group(1)) > 31: raise ValueError(f'{s}: not a VFP double register')
    n = int(m.group(1)); return n & 15, n >> 4


def ops(s):
    """The operands, split on commas that are not inside [..] or {..}"""
    out, depth, cur = [], 0, ''
    for ch in s:
        if ch in '[{': depth += 1
        elif ch in ']}': depth -= 1
        if ch == ',' and depth == 0:
            out.append(cur.strip()); cur = ''
        else:
            cur += ch
    if cur.strip(): out.append(cur.strip())
    return out


def split_mnemonic(m):
    """(base, condition, S bit, datatype suffix): 'movne' -> mov, ne; 'vmovlo.f32' -> vmov, lo, .f32;
    'ldrsb' stays one base (the longest known one), 'movs' is mov with S"""
    dt = ''
    if '.' in m:
        m, dt = m.split('.', 1); dt = '.' + dt
    for cut in range(len(m), 1, -1):   # the longest base wins: ldrsb is not ldr + sb
        base, tail = m[:cut], m[cut:]
        if base not in BASES: continue
        if tail == '': return base, 14, 0, dt
        if tail in CONDS: return base, CONDS[tail], 0, dt
        if tail == 's': return base, 14, 1, dt
    raise ValueError(f'{m}{dt}: unknown ARM mnemonic')


def imm12(v):
    """The 12-bit rotated immediate of v (ARM ARM A5.2.4), or None when v has none"""
    v &= 0xFFFFFFFF
    for rot in range(16):
        x = ((v << (2 * rot)) | (v >> (32 - 2 * rot))) & 0xFFFFFFFF if rot else v
        if x < 256:
            back = ((x >> (2 * rot)) | (x << (32 - 2 * rot))) & 0xFFFFFFFF if rot else x
            if back == v: return (rot << 8) | x
    return None


def shift_of(s):
    """(type, imm, register) of a shift operand: 'lsl #2' -> (0, 2, None), 'lsr r3' -> (1, 0, 3)"""
    m = re.fullmatch(r'(lsl|lsr|asr|ror)\s+(#?\S+)', s)
    if not m: raise ValueError(f'{s}: not a shift')
    t, v = m.group(1), m.group(2)
    if v.startswith('#'): return SHIFT[t], num(v) & 31, None
    return SHIFT[t], 0, core_reg(v)


def arm_dp(base, cond, s, op, dt=''):
    """Data processing (register, immediate, shifted register) and its aliases (mov, cmp, tst, lsl ...)"""
    if base in SHIFT:   # lsl/lsr/asr/ror Rd, Rm[, #imm | Rs]: mov Rd, Rm, <shift>; with two operands Rm is Rd
        sh = SHIFT[base]
        if len(op) == 2: rd, rm, a = core_reg(op[0]), core_reg(op[0]), op[1]
        elif len(op) == 3: rd, rm, a = core_reg(op[0]), core_reg(op[1]), op[2]
        else: raise ValueError(f'{base} {op}')
        if a.startswith('#'):
            return (cond << 28) | (13 << 21) | (s << 20) | (rd << 12) | ((num(a) & 31) << 7) | (sh << 5) | rm
        return (cond << 28) | (13 << 21) | (s << 20) | (rd << 12) | rm | (core_reg(a) << 8) | (sh << 5) | (1 << 4)
    o = DP[base]
    if base in ('mov', 'mvn'):
        rd = core_reg(op[0])
        if len(op) == 2 and op[1].startswith('#'):
            r = imm12(num(op[1]))
            if r is None and base == 'mov' and (c := imm12(~num(op[1]) & 0xFFFFFFFF)) is not None: r, o = c, DP['mvn']
            if r is None: raise ValueError(f'{op[1]}: not an ARM immediate')
            return (cond << 28) | (1 << 25) | (o << 21) | (s << 20) | (rd << 12) | r
        if len(op) == 2: return (cond << 28) | (o << 21) | (s << 20) | (rd << 12) | core_reg(op[1])
        if len(op) == 3:
            sh, si, sr = shift_of(op[2]); rm = core_reg(op[1])
            if sr is None: return (cond << 28) | (o << 21) | (s << 20) | (rd << 12) | (si << 7) | (sh << 5) | rm
            return (cond << 28) | (o << 21) | (s << 20) | (rd << 12) | rm | (sr << 8) | (sh << 5) | (1 << 4)
        raise ValueError(f'{base} {op}')
    if base in DP_NO_RD:
        rn, rest, rd, s = core_reg(op[0]), op[1:], 0, 1
    elif len(op) == 2:   # the two-operand alias (sbc r0, r0 is sbc r0, r0, r0; add r0, #1 is add r0, r0, #1)
        rd = rn = core_reg(op[0]); rest = op[1:]
    else:
        rd, rn, rest = core_reg(op[0]), core_reg(op[1]), op[2:]
    if len(rest) == 1 and rest[0].startswith('#'):
        v, r = num(rest[0]), None
        if v < 0 and base in ('add', 'sub', 'cmp', 'cmn'):   # the assembler's alias: sub ..., #-1 is add ..., #1
            v, o = -v, {'add': DP['sub'], 'sub': DP['add'], 'cmp': DP['cmn'], 'cmn': DP['cmp']}[base]
        r = imm12(v)
        if r is None: raise ValueError(f'{rest[0]}: not an ARM immediate')
        return (cond << 28) | (1 << 25) | (o << 21) | (s << 20) | (rn << 16) | (rd << 12) | r
    if len(rest) == 1: rm, sh, si, sr = core_reg(rest[0]), 0, 0, None
    elif len(rest) == 2: rm, (sh, si, sr) = core_reg(rest[0]), shift_of(rest[1])
    else: raise ValueError(f'{base} {op}')
    if sr is not None: raise ValueError(f'{base} {op}: register shift')
    return (cond << 28) | (o << 21) | (s << 20) | (rn << 16) | (rd << 12) | (si << 7) | (sh << 5) | rm


def reglist(s):
    m = 0
    for r in s.strip('{}').split(','):
        r = r.strip()
        if '-' in r:
            a, b = (core_reg(x) for x in r.split('-'))
            for i in range(a, b + 1): m |= 1 << i
        else: m |= 1 << core_reg(r)
    return m


def arm_mem(base, cond, s, op, dt=''):
    """Load / store word, byte, half and signed byte/half: [Rn, #off], [Rn, Rm, lsl #n], [Rn], #off, [Rn, #off]!"""
    l, h = dict(ldr=(1, None), str=(0, None), ldrb=(1, None), strb=(0, None), ldrh=(1, 0xB), strh=(0, 0xB),
                ldrsb=(1, 0xD), ldrsh=(1, 0xF))[base]
    b = 1 if base in ('ldrb', 'strb') else 0
    rd = core_reg(op[0]); addr = op[1]
    if addr[0] != '[': raise ValueError(f'{base} {op}')
    close = addr.index(']')
    inner = addr[1:close].split(',')
    rn = core_reg(inner[0])
    tail = addr[close + 1:].strip()
    if tail == '!': tail = ''
    post = tail.lstrip(',').strip() or (op[2] if len(op) > 2 else '')
    p, w, u, off, i, si, st = 1, 1 if addr.endswith('!') else 0, 1, 0, 0, 0, 0
    if len(inner) > 1 and inner[1].strip():
        a = inner[1].strip()
        if a.startswith('#'):
            v = num(a); u = 1 if v >= 0 else 0; off = abs(v)
        else:
            i = 1; off = core_reg(a)
            if len(inner) > 2:
                st, si, sr = shift_of(','.join(inner[2:]).strip())
                if sr is not None: raise ValueError(f'{base} {op}: register shift')
    if post:
        p, w = 0, 0
        v = num(post); u = 1 if v >= 0 else 0; off = abs(v)
    if h is not None:
        if i: return (cond << 28) | (p << 24) | (u << 23) | (w << 21) | (l << 20) | (rn << 16) | (rd << 12) | (h << 4) | 0x90 | off
        if off >= 256: raise ValueError(f'{base} {op}: offset too large')
        return (cond << 28) | (p << 24) | (u << 23) | (1 << 22) | (w << 21) | (l << 20) | (rn << 16) | (rd << 12) | ((off & 0xF0) << 4) | (h << 4) | 0x90 | (off & 0xF)
    return (cond << 28) | (1 << 26) | (i << 25) | (p << 24) | (u << 23) | (b << 22) | (w << 21) | (l << 20) | (rn << 16) | (rd << 12) | (si << 7) | (st << 5) | off


def arm_block(base, cond, s, op, dt=''):
    rn = core_reg(op[0].rstrip('!'))
    w = 1 if op[0].endswith('!') else 0
    l = 1 if base == 'ldm' else 0
    return (cond << 28) | 0x08000000 | (1 << 23) | (w << 21) | (l << 20) | (rn << 16) | reglist(op[1])   # ia


def arm_stack(base, cond, s, op, dt=''):
    m = reglist(op[0])
    if m & (m - 1) == 0:   # one register: the assembler's str / ldr with pre-indexed sp, as clang does
        r = m.bit_length() - 1
        return (cond << 28) | (0x052D0004 if base == 'push' else 0x049D0004) | (r << 12)
    return (cond << 28) | (0x092D0000 if base == 'push' else 0x08BD0000) | m


def arm_misc(base, cond, s, op, dt=''):
    if base == 'nop': return (cond << 28) | 0x0320F000   # ARMv6K NOP
    if base == 'bx': return (cond << 28) | 0x012FFF10 | core_reg(op[0])
    if base == 'clz': return (cond << 28) | 0x016F0F10 | (core_reg(op[0]) << 12) | core_reg(op[1])
    if base in ('uxtb', 'sxtb', 'uxth', 'sxth'):
        return (cond << 28) | dict(uxtb=0xE6EF0070, sxtb=0xE6AF0070, uxth=0xE6FF0070, sxth=0xE6BF0070)[base] & 0x0FFFFFFF | \
            (core_reg(op[0]) << 12) | core_reg(op[1])
    if base in ('rev', 'rev16', 'revsh'):
        return (cond << 28) | dict(rev=0xE6BF0F30, rev16=0xE6BF0FB0, revsh=0xE6FF0FB0)[base] & 0x0FFFFFFF | (core_reg(op[0]) << 12) | core_reg(op[1])
    if base in ('wfe', 'wfi', 'sev', 'yield'): return (cond << 28) | 0x0320F000 | {'yield': 1, 'wfe': 2, 'wfi': 3, 'sev': 4}[base]
    if base in ('svc', 'bkpt', 'udf', 'hint'):
        v = num(op[0]) if op else 0
        if base == 'svc': return (cond << 28) | 0x0F000000 | (v & 0xFFFFFF)
        if base == 'hint': return (cond << 28) | 0x0320F000 | (v & 0xFF)
        return (cond << 28) | (0x01200070 if base == 'bkpt' else 0x07F000F0) | ((v & 0xFFF0) << 4) | (v & 0xF)
    if base == 'mul':
        rd, rm, rs = core_reg(op[0]), core_reg(op[1]), core_reg(op[2])
        return (cond << 28) | (s << 20) | (rd << 16) | (rs << 8) | 0x90 | rm
    if base == 'uxtab': return (cond << 28) | 0xE6E00070 | (core_reg(op[0]) << 12) | (core_reg(op[1]) << 16) | core_reg(op[2])
    if base in ('movw', 'movt'):
        v = num(op[1])
        return (cond << 28) | (0x03000000 if base == 'movw' else 0x03400000) | ((v & 0xF000) << 4) | (core_reg(op[0]) << 12) | (v & 0xFFF)
    raise ValueError(f'{base} {op}')


def is_vreg(s):
    return bool(re.fullmatch(r'[sd]\d+', s.strip().lower()))


def vfp_reg(s):
    """(field, extra bit) of a VFP register, single or double"""
    return dreg(s) if s.strip().lower().startswith('d') else sreg(s)


def arm_vfp(base, cond, s, op, dt=''):
    """VFP: arithmetic (vadd, vsub, vmul, vdiv, vneg, vsqrt, vcvt, vsel), vmov (core <-> single, single <-> single),
    vldr / vstr and vpush / vpop"""
    if base in ('vpush', 'vpop'):
        regs = []
        for part in op[0].strip('{}').split(','):
            part = part.strip()
            if '-' in part:
                a, b = (x.strip() for x in part.split('-'))
                regs += [a[0] + str(i) for i in range(int(a[1:]), int(b[1:]) + 1)]
            else: regs.append(part)
        f, x = vfp_reg(regs[0])
        single = regs[0].startswith('s')
        n = len(regs) * (1 if single else 2)   # in single registers
        return (cond << 28) | (0x0D2D0A00 if base == 'vpush' else 0x0CBD0A00) | (x << 22) | (f << 12) | (0 if single else 0x100) | n
    if base in ('vldr', 'vstr'):
        f, x = vfp_reg(op[0]); addr = op[1]
        rn = core_reg(addr[1:addr.index(']')].split(',')[0])
        off = 0
        if ',' in addr: off = num(addr[addr.index(',') + 1:addr.index(']')])
        if off % 4 or not -1020 <= off <= 1020: raise ValueError(f'{base} {op}: offset')
        return (cond << 28) | (0x0D100A00 if base == 'vldr' else 0x0D000A00) | ((1 if off >= 0 else 0) << 23) | (rn << 16) | (f << 12) | (x << 22) | (abs(off) // 4)
    if base == 'vmov' and len(op) == 2:
        a, b = op[0].strip(), op[1].strip()
        if is_vreg(a) and is_vreg(b):   # vmov.f32 Sd, Sm
            fd, xd = sreg(a); fm, xm = sreg(b)
            return (cond << 28) | 0x0EB00A40 | (xd << 22) | (fd << 12) | (xm << 5) | fm
        if is_vreg(a):   # vmov Sd, Rt
            fd, xd = sreg(a); rt = core_reg(b)
            return (cond << 28) | 0x0E000A10 | (fd << 16) | (rt << 12) | (xd << 7)
        fd, xd = sreg(b); rt = core_reg(a)   # vmov Rt, Sd
        return (cond << 28) | 0x0E100A10 | (fd << 16) | (rt << 12) | (xd << 7)
    if base in ('vadd', 'vsub', 'vmul', 'vdiv', 'vsel'):
        fd, xd = sreg(op[0]); fn, xn = sreg(op[1]); fm, xm = sreg(op[2])
        o = dict(vadd=0x0E300A00, vsub=0x0E300A40, vmul=0x0E200A00, vdiv=0x0E800A00, vsel=0x0E000A00)[base]
        m = {0: 0, 6: 1, 10: 2, 12: 3}[cond] if base == 'vsel' else 0   # VSEL's condition is in bits 21:20, its own field 1111
        c = 0xF if base == 'vsel' else cond
        return (c << 28) | o | (m << 20) | (xd << 22) | (fn << 16) | (fd << 12) | (xn << 7) | (xm << 5) | fm
    if base in ('vneg', 'vsqrt', 'vcvt'):
        fd, xd = sreg(op[0]); fm, xm = sreg(op[1])
        o = 0x0EB10AC0 if base == 'vsqrt' else 0x0EB10A40   # vneg.f32 (vcvt's is set below)
        if base == 'vcvt':
            t = (dt.lstrip('.').split('.') + [None, None])[:2]
            o = {('f32', 's32'): 0x0EB80AC0, ('f32', 'u32'): 0x0EB80A40, ('s32', 'f32'): 0x0EBD0AC0, ('u32', 'f32'): 0x0EB80A40}[tuple(t)]
        return (cond << 28) | o | (xd << 22) | (fd << 12) | (xm << 5) | fm
    raise ValueError(f'{base} {op}')


BASES = {m: arm_dp for m in DP}
BASES.update({m: arm_dp for m in SHIFT})
BASES.update({m: arm_mem for m in ('ldr', 'str', 'ldrb', 'strb', 'ldrh', 'strh', 'ldrsb', 'ldrsh')})
BASES.update({m: arm_block for m in ('ldm', 'stm')})
BASES.update({m: arm_stack for m in ('push', 'pop')})
BASES.update({m: arm_misc for m in ('nop', 'bx', 'clz', 'uxtb', 'sxtb', 'uxth', 'sxth', 'uxtab', 'movw', 'movt', 'rev', 'rev16', 'revsh', 'mul', 'svc', 'bkpt', 'udf', 'hint', 'wfe', 'wfi', 'sev', 'yield')})
BASES.update({m: arm_vfp for m in ('vadd', 'vsub', 'vmul', 'vdiv', 'vsel', 'vneg', 'vsqrt', 'vcvt', 'vmov', 'vldr', 'vstr', 'vpush', 'vpop')})


def assemble(line):
    """The ARM word of one normalized instruction (a line of ARM assembly)"""
    parts = line.split(None, 1)
    base, cond, s, dt = split_mnemonic(parts[0])
    op = ops(parts[1]) if len(parts) > 1 else []
    return BASES[base](base, cond, s, op, dt) & 0xFFFFFFFF
