"""Follow ARM BLX-immediate calls into Thumb code. Normalize ordinary Thumb
instructions to ARM for arm32_xlate, keeping the original PCs for interworking."""
import os
import re
import struct
import subprocess
import sys

import arm32_asm
import capstone
import nso

REG = dict(sp=13, lr=14, pc=15, ip=12, fp=11, sl=10, sb=9, **{f'r{i}': i for i in range(13)})
COND = 'eq ne hs lo mi pl vs vc hi ls ge lt gt le'.split()


def number(s):
    return int(s.lstrip('#'), 0)


def roots(text):
    # Inline literals also decode as BLX. Only follow calls to a Thumb function
    # prologue saving LR. Further direct calls are known from the Thumb CFG.
    for match in re.finditer(b'[\\xfa\\xfb]', text):
        at = match.start() - 3
        if at < 0 or at % 4: continue
        w, = struct.unpack_from('<I', text, at)
        target = at + 8 + ((w & 0xffffff) << 2) + ((w >> 23) & 2) - ((w & 0x800000) << 3)
        if 0 <= target <= len(text) - 4 and (text[target + 1] == 0xb5 or
                (text[target:target + 2] == b'\x2d\xe9' and text[target + 3] & 0x40)):
            yield target


def decode(text):
    md = capstone.Cs(capstone.CS_ARCH_ARM, capstone.CS_MODE_THUMB)
    todo = set(roots(text))
    seen = {}
    while todo:
        start = todo.pop()
        if start in seen or not 0 <= start < len(text): continue
        for pc, width, m, op in md.disasm_lite(text[start:start + 65536], start):
            if pc in seen: break
            m = m.removesuffix('.w')
            seen[pc] = width, m, op
            if m in ('b', 'bl', 'cbz', 'cbnz') or (m.startswith('b') and m[1:] in COND):
                todo.add(number(op.split(', ')[-1]))
            if m in ('tbb', 'tbh'):
                # Clang bounds the index with CMP before dispatch. TBB/TBH
                # offsets count halfwords from PC+4 even for a separate table.
                base, idx = op.strip('[]').split(', ')[:2]
                table = pc + 4 if base == 'pc' else None
                for p in range(pc - 2, max(-1, pc - 128), -2):
                    if p not in seen: continue
                    _, prev, args = seen[p]
                    if prev == 'addw' and args.startswith(base + ', pc, '):
                        table = ((p + 4) & ~3) + number(args.split(', ')[2])
                    if prev == 'cmp' and args.startswith(idx + ', #'):
                        n = number(args.split(', ')[1]) + 1
                        if table is not None and 0 < n <= 65536 and table + n * (2 if m == 'tbh' else 1) <= len(text):
                            for v in struct.unpack_from('<' + str(n) + ('B' if m == 'tbb' else 'H'), text, table):
                                todo.add(pc + 4 + 2 * v)
                        break
                break
            if m in ('b', 'bx') or (m == 'pop' and 'pc' in op): break
    # The backend lays instructions out in PC order. A gap is valid only
    # after an unconditional transfer, never as a silent skip over unknown code.
    for pc, (width, m, op) in seen.items():
        if pc + width not in seen and m not in ('b', 'bx', 'tbb', 'tbh') and not (m == 'pop' and 'pc' in op):
            raise ValueError(f'incomplete Thumb block after {pc:#x} ({m} {op})')
    return seen


def lower(width, m, op):
    """Records are (Thumb PC, operation, operand, ARM word or branch target).
    Use the ARM assembler for register aliases, IT conditions and VFP encodings."""
    args = op.split(', ')
    if m == 'b' or (m.startswith('b') and m[1:] in COND):
        return 1, 14 if m == 'b' else COND.index(m[1:]), number(op) | 1
    if m in ('bl', 'blx'):
        if op.startswith('#'): return 2, width, number(op) | (m == 'bl')
        return 3, width, REG[op]
    if m in ('cbz', 'cbnz'): return 4, REG[args[0]] | ((m == 'cbnz') << 4), number(args[1]) | 1
    if m in ('tbb', 'tbh'):
        base, idx = op.strip('[]').split(', ')[:2]
        return 5, REG[base], REG[idx] | ((m == 'tbh') << 4)
    if m == 'orn' and len(args) == 3 and all(a in REG for a in args):
        return 6, REG[args[0]], REG[args[1]] | (REG[args[2]] << 4)
    if m.startswith('it'): return 0, 0, 'nop'
    if m in ('ldrd', 'strd'):
        match = re.fullmatch(r'(\w+), (\w+), \[(\w+)(?:, #([\dxabcdef-]+))?\]', op)
        if match:
            a, b, base, disp = match.groups()
            off = int(disp or '0', 0)
            if m == 'strd' or a != base:
                return 0, 0, [f'{m[:3]} {a}, [{base}, #{off}]', f'{m[:3]} {b}, [{base}, #{off + 4}]']
    if m == 'addw': m = 'add'
    if m == 'adr': m, op = 'add', args[0] + ', pc, ' + args[1]
    if m in ('adds', 'subs', 'ands', 'orrs', 'bics', 'eors', 'add', 'sub', 'and', 'orr', 'bic', 'eor') and len(args) == 2:
        op = args[0] + ', ' + op
    return 0, int('pc' in op and ('[pc' in op or '#' in op)), m + ' ' + op


def records(seen):
    """The translator's (PC, operation, operand, ARM word) records, 16 bytes each, in PC order.
    Each normalized instruction is assembled to its ARM word here (arm32_asm), not by clang:
    the phone's in-process packer cannot start a program."""
    out = bytearray()
    for pc, insn in sorted(seen.items()):
        kind, arg, code = lower(*insn)
        for word in (code if isinstance(code, list) else [code]):
            w = word if isinstance(word, int) else arm32_asm.assemble(word)
            out += struct.pack('<4I', pc, kind, arg, w)
    return bytes(out)


if __name__ == '__main__':
    mod = nso.read(sys.argv[2])
    seen = decode(mod.image[:mod.text_end])
    recs = records(seen) if seen else b''
    target = sys.argv[1]
    if target.endswith(('.so', '.dylib')):   # the translator as a library (the phone's in-process packer: android/ONDEVICE.md)
        import ctypes
        try:
            lib = ctypes.CDLL(target)
        except OSError as e:   # not in the APK (an old install) or the wrong ABI
            sys.exit(f'{target}: {e}')
        fn = lib.arm32_xlate_nso   # int arm32_xlate_nso(const char *in, const char *out_prefix, int thumb, const uint8_t *recs, size_t len)
        fn.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_size_t]
        fn.restype = ctypes.c_int
        log, saved = os.environ.get('ARM32_XLATE_LOG'), None   # the C translator writes to stderr: the pack's log file gets it
        if log:
            fd = os.open(log, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o644)
            saved = os.dup(2); os.dup2(fd, 2); os.close(fd)
        try:
            rc = fn(os.fsencode(sys.argv[2]), os.fsencode(sys.argv[3]), 1 if seen else 0, recs, len(recs))
        finally:
            if saved is not None:
                sys.stderr.flush(); os.dup2(saved, 2); os.close(saved)
        sys.exit(rc)
    subprocess.run([target, *sys.argv[2:], '--thumb'], input=recs, check=True)
