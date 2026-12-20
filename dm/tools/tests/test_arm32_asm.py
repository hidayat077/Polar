"""arm32_asm: the ARM words of the lines arm32_thumb.py normalizes Thumb code into.

The table is clang's output (the assembler the PC packer used before); test_matches_clang
checks generated variants against clang itself wherever it is installed.
"""
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import arm32_asm as asm

KNOWN = {
    'add r0, r1, #1': 0xe2810001,
    'addne r1, r5, r2, lsr #2': 0x10851122,
    'subs r0, r0, #7': 0xe2500007,
    'and r1, r1, r5, lsl #1': 0xe0011085,
    'orr r2, r3, r4': 0xe1832004,
    'mov r0, #0xff': 0xe3a000ff,
    'movs r1, r2': 0xe1b01002,
    'mvn r3, #0': 0xe3e03000,
    'mov r0, #-1': 0xe3e00000,
    'cmp r0, #0x2f': 0xe350002f,
    'cmpeq r1, #0': 0x03510000,
    'tst r2, r3': 0xe1120003,
    'lsls r0, r1, #2': 0xe1b00101,
    'lsr r1, r6, r3': 0xe1a01336,
    'ldr r0, [r5, fp, lsl #2]': 0xe795010b,
    'ldrb r1, [fp, r4]': 0xe7db1004,
    'str r8, [sp, #-4]!': 0xe52d8004,
    'ldr r8, [sp], #4': 0xe49d8004,
    'ldrh r0, [r1, #8]': 0xe1d100b8,
    'ldrsb r1, [fp]': 0xe1db10d0,
    'push {r4, r5, r6, lr}': 0xe92d4070,
    'pop {r4, r5, r6, pc}': 0xe8bd8070,
    'stm r3!, {r0, r1, r2}': 0xe8a30007,
    'clz r0, r1': 0xe16f0f11,
    'uxtb r2, r3': 0xe6ef2073,
    'sxtb r2, r3': 0xe6af2073,
    'uxtab r2, r2, r0': 0xe6e22070,
    'movw r0, #0x1234': 0xe3010234,
    'movt r0, #0x5678': 0xe3450678,
    'bx ip': 0xe12fff1c,
    'nop': 0xe320f000,
    'vmov s0, r1': 0xee001a10,
    'vmov r1, s0': 0xee101a10,
    'vmov.f32 s5, s17': 0xeef02a68,
    'vadd.f32 s1, s3, s5': 0xee710aa2,
    'vdiv.f32 s0, s4, s2': 0xee820a01,
    'vldr s5, [r1, #4]': 0xedd12a01,
    'vstr s5, [r2, #8]': 0xedc22a02,
    'vpush {s16-s19}': 0xed2d8a04,
    'vpop {d8}': 0xecbd8b02,
    'vcvt.f32.s32 s2, s3': 0xeeb81ae1,
    'vseleq.f32 s0, s0, s2': 0xfe000a01,
    'vsqrt.f32 s0, s0': 0xeeb10ac0,
    'vneg.f32 s0, s0': 0xeeb10a40,
}


def clang_words(lines):
    """The ARM words of lines, assembled by clang's integrated assembler"""
    src = '.syntax unified\n.arm\n.text\n' + '\n'.join(lines) + '\n'
    elf = subprocess.run(['clang', '-target', 'armv7-none-eabi', '-march=armv8-a', '-mfpu=neon-fp-armv8', '-x', 'assembler', '-c', '-o', '-', '-'],
                         input=src.encode(), stdout=subprocess.PIPE, check=True).stdout
    off, = struct.unpack_from('<I', elf, 32)
    size, count = struct.unpack_from('<HH', elf, 46)
    for i in range(count):
        _, typ, flags, _, start, length = struct.unpack_from('<6I', elf, off + i * size)
        if typ == 1 and flags & 4: text = elf[start:start + length]
    return struct.unpack(f'<{len(text) // 4}I', text)


class Arm32Asm(unittest.TestCase):
    def test_known_encodings(self):
        for line, word in KNOWN.items():
            with self.subTest(line=line): self.assertEqual(asm.assemble(line), word, line)

    def test_unknown_instruction_is_an_error(self):
        with self.assertRaises(ValueError): asm.assemble('frobnicate r0, r1')

    @unittest.skipUnless(shutil.which('clang'), 'needs clang')
    def test_matches_clang(self):
        lines = list(KNOWN)
        for rd in (0, 1, 7, 12):
            for rn in (0, 3, 9, 13):
                lines += [f'add r{rd}, r{rn}, #{8 * rn + 1}', f'adds r{rd}, r{rn}, r{rd}, lsl #{rd}',
                          f'subs r{rd}, r{rn}, #{rd}', f'ldr r{rd}, [r{rn}, #{4 * rd}]', f'strb r{rd}, [r{rn}, r{rd}]',
                          f'ldrh r{rd}, [r{rn}, #{2 * rd}]', f'movs r{rd}, r{rn}', f'orrs r{rd}, r{rn}, r{rd}']
        for i in range(4):
            lines += [f'vadd.f32 s{i}, s{i + 1}, s{i + 2}', f'vmov s{i + 1}, r{i}', f'vldr s{i}, [r{i}, #{4 * i}]']
        for line, want in zip(lines, clang_words(lines)):
            with self.subTest(line=line): self.assertEqual(asm.assemble(line), want, line)


if __name__ == '__main__':
    unittest.main()
