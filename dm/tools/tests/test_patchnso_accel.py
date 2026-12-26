"""Tests for dm/tools/patchnso_accel.c (libpatchnso.so): verifies x18 pre-filter, scan_ranges, and spin_filter match patch_nso.py's Python semantics."""
import ctypes
import os
import shutil
import struct
import subprocess
import tempfile
import unittest

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), '../../..'))
SRC = os.path.join(REPO, 'dm/tools/patchnso_accel.c')

_lib_cache = []


def _build_lib():
    if not _lib_cache:
        cc = shutil.which('clang') or shutil.which('cc')
        lib = None
        if cc:
            td = tempfile.mkdtemp(prefix='libpatchnso_')
            lib = os.path.join(td, 'libpatchnso.so')
            r = subprocess.run([cc, '-O2', '-shared', '-fPIC', '-Wall', '-Wextra', '-Werror', SRC, '-o', lib],
                               capture_output=True, text=True)
            if r.returncode:
                raise AssertionError(f'patchnso_accel.c failed to compile:\n{r.stdout}{r.stderr}')
        _lib_cache.append(lib)
    return _lib_cache[0]


class PatchNsoAccelTest(unittest.TestCase):
    def setUp(self):
        self.so = _build_lib()
        if not self.so:
            self.skipTest('no C compiler available')
        lib = ctypes.CDLL(self.so)
        lib.pns_x18_filter.argtypes = [ctypes.c_void_p, ctypes.c_uint64, ctypes.c_uint64, ctypes.POINTER(ctypes.c_uint32), ctypes.c_size_t]
        lib.pns_x18_filter.restype = ctypes.c_int64
        lib.pns_scan_ranges.argtypes = [
            ctypes.c_void_p, ctypes.c_uint64,
            ctypes.POINTER(ctypes.c_uint64), ctypes.POINTER(ctypes.c_uint64), ctypes.c_size_t,
            ctypes.c_uint32,
            ctypes.c_void_p, ctypes.c_size_t,
            ctypes.c_void_p, ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_size_t), ctypes.POINTER(ctypes.c_size_t),
        ]
        lib.pns_scan_ranges.restype = ctypes.c_int
        lib.pns_spin_filter.argtypes = [
            ctypes.c_void_p, ctypes.c_uint64,
            ctypes.POINTER(ctypes.c_uint32), ctypes.POINTER(ctypes.c_uint32), ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_uint64), ctypes.POINTER(ctypes.c_uint64), ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_uint8),
        ]
        lib.pns_spin_filter.restype = ctypes.c_int64
        self.lib = lib

    def test_x18_and_scan_ranges(self):
        words = [
            0xD503201F,  # 0x00: nop
            0xAA1203E0,  # 0x04: mov x0, x18 (rm=18)
            0xD4000021,  # 0x08: svc #1
            0xD53BD048,  # 0x0c: mrs x8, tpidr_el0
            0xD51BD048,  # 0x10: msr tpidr_el0, x8
            0xD53BD069,  # 0x14: mrs x9, tpidrro_el0
            0xD53BE02A,  # 0x18: mrs x10, cntpct_el0
            0xD53BE04B,  # 0x1c: mrs x11, cntvct_el0
            0xD53B002C,  # 0x20: mrs x12, ctr_el0
            0xCB2063FF,  # 0x24: sub sp, sp, x0 (sp_align, rm=0)
            0xCB3263FF,  # 0x28: sub sp, sp, x18 (NOT sp_align; x18 site)
            0x35FFFFE8,  # 0x2c: cbnz w8, -4 (0x28)
        ]
        img = bytearray(struct.pack(f'<{len(words)}I', *words))
        buf = (ctypes.c_char * len(img)).from_buffer(img)

        # x18 filter
        n = self.lib.pns_x18_filter(buf, 0, len(img), None, 0)
        self.assertEqual(n, 2)
        arr = (ctypes.c_uint32 * n)()
        self.assertEqual(self.lib.pns_x18_filter(buf, 0, len(img), arr, n), 2)
        self.assertEqual(list(arr), [0x04, 0x28])

        # scan_ranges
        rs = (ctypes.c_uint64 * 1)(0)
        re_ = (ctypes.c_uint64 * 1)(len(img))
        nk, ns = ctypes.c_size_t(0), ctypes.c_size_t(0)
        self.assertEqual(self.lib.pns_scan_ranges(buf, len(img), rs, re_, 1, 512, None, 0, None, 0, ctypes.byref(nk), ctypes.byref(ns)), 0)
        self.assertEqual((nk.value, ns.value), (8, 1))
        karr = (ctypes.c_uint32 * (nk.value * 3))()
        sarr = (ctypes.c_uint32 * (ns.value * 2))()
        self.assertEqual(self.lib.pns_scan_ranges(buf, len(img), rs, re_, 1, 512, karr, nk.value, sarr, ns.value, ctypes.byref(nk), ctypes.byref(ns)), 0)
        kinds = [(karr[i], karr[i + 1], karr[i + 2]) for i in range(0, len(karr), 3)]
        self.assertEqual(kinds, [
            (0x08, 1, 1),   # svc
            (0x0c, 2, 0),   # tpidr_r
            (0x10, 3, 0),   # tpidr_w
            (0x14, 4, 0),   # tpidrro_r
            (0x18, 5, 10),  # cntpct
            (0x1c, 6, 11),  # cntvct
            (0x20, 7, 12),  # ctr
            (0x24, 8, 0),   # sp_align
        ])
        self.assertEqual(list(sarr), [0x28, 0x2c])

    def test_spin_filter_cases(self):
        words = [
            # 0x00..0x08: real spin wait (ldr w8, [x0]; cmp w8, #0; b.eq 0x00) -> KEEP
            0xB9400008, 0x7100011F, 0x54FFFFC0,
            # 0x0c..0x18: standalone rmw4 (ldaxr w9, [x8]; add w10, w9, #1; stlxr w11, w10, [x8]; cbnz w11, 0x0c) -> DROP
            0x885FFD09, 0x1100052A, 0x880BFD0A, 0x35FFFFAB,
            # 0x1c..0x20: single-block self-mod loop (add w1, w1, #1; cbnz w1, 0x1c) -> DROP
            0x11000421, 0x35FFFFE1,
            # 0x24..0x28: prfm loop (prfm pldl1keep, [x0]; cbnz w0, 0x24) -> MUST KEEP (prfm rd=0 is NOT a def of x0!)
            0xF9800000, 0x35FFFFE0,
            # 0x2c..0x34: same as real spin wait, but inside DATA_BLOCKS -> DROP
            0xB9400008, 0x7100011F, 0x54FFFFC0,
        ]
        img = bytearray(struct.pack(f'<{len(words)}I', *words))
        buf = (ctypes.c_char * len(img)).from_buffer(img)
        heads = (ctypes.c_uint32 * 5)(0x00, 0x0c, 0x1c, 0x24, 0x2c)
        his = (ctypes.c_uint32 * 5)(0x08, 0x18, 0x20, 0x28, 0x34)
        ds = (ctypes.c_uint64 * 1)(0x2c)
        de = (ctypes.c_uint64 * 1)(0x38)
        keep = (ctypes.c_uint8 * 5)()
        kept = self.lib.pns_spin_filter(buf, len(img), heads, his, 5, ds, de, 1, keep)
        self.assertEqual(kept, 2)
        self.assertEqual(list(keep), [1, 0, 0, 1, 0])

    def test_count_sure_valid(self):
        fn = self.lib.pns_count_sure_valid
        fn.argtypes = [ctypes.c_void_p, ctypes.c_uint64, ctypes.c_uint64, ctypes.c_uint64]
        fn.restype = ctypes.c_uint64
        # 4 unconditionally valid instructions + 2 undecodable zeros
        words = [0xD503201F, 0xD65F03C0, 0xB9400008, 0x91000421, 0x00000000, 0x00000000]
        img = bytearray(struct.pack(f'<{len(words)}I', *words))
        buf = (ctypes.c_char * len(img)).from_buffer(img)
        self.assertEqual(fn(buf, 0, len(img), 0), 4)
        self.assertEqual(fn(buf, 0, len(img), 3), 3)  # early exit at target
        self.assertEqual(fn(buf, 0, len(img), 5), 4)  # below target

    def test_spin_filter_ex_cfg(self):
        fn = self.lib.pns_spin_filter_ex
        fn.argtypes = [
            ctypes.c_void_p, ctypes.c_uint64,
            ctypes.POINTER(ctypes.c_uint32), ctypes.POINTER(ctypes.c_uint32), ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_uint64), ctypes.POINTER(ctypes.c_uint64), ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_uint32), ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_uint8),
        ]
        fn.restype = ctypes.c_int64
        words = [
            # 0x00..0x08: real spin wait (ldr w8, [x0]; cmp w8, #0; b.eq 0x00) -> KEEP
            0xB9400008, 0x7100011F, 0x54FFFFC0,
            # 0x0c..0x14: counted loop (add x1, x1, #1; cmp x1, x2; b.ne 0x0c) -> DROP
            0x91000421, 0xEB02003F, 0x54FFFFC1,
            # 0x18..0x20: same counted loop, but 0x18 is in touched -> KEEP (conservative)
            0x91000421, 0xEB02003F, 0x54FFFFC1,
            # 0x24..0x28: CAS loop (cas w0, w1, [x2]; cbnz w0, 0x24) -> DROP (stop)
            0x88A07C41, 0x35FFFFE0,
            # 0x2c..0x30: AdvSIMD st2 loop (st2 {v0.2d, v1.2d}, [x0]; cbnz w1, 0x2c) -> DROP (stop)
            0x4C008000, 0x35FFFFE1,
            # 0x34..0x3c: prfm loop (prfm pldl1keep, [x0]; cmp x0, #0; b.eq 0x34) -> KEEP (prfm bailout)
            0xF9800000, 0xF100001F, 0x54FFFFC0,
            # 0x40..0x4c: sp-modifying loop reading sp (ldr x0, [sp]; sub sp, sp, #16; cmp x0, #0; b.ne 0x40) -> DROP
            0xF94003E0, 0xD10043FF, 0xF100001F, 0x54FFFFA1,
        ]
        img = bytearray(struct.pack(f'<{len(words)}I', *words))
        buf = (ctypes.c_char * len(img)).from_buffer(img)
        heads = (ctypes.c_uint32 * 7)(0x00, 0x0c, 0x18, 0x24, 0x2c, 0x34, 0x40)
        his = (ctypes.c_uint32 * 7)(0x08, 0x14, 0x20, 0x28, 0x30, 0x3c, 0x4c)
        touched = (ctypes.c_uint32 * 1)(0x18)
        keep = (ctypes.c_uint8 * 7)()
        kept = fn(buf, len(img), heads, his, 7, None, None, 0, touched, 1, keep)
        self.assertEqual(kept, 3)
        self.assertEqual(list(keep), [1, 0, 1, 0, 0, 1, 0])

    def test_pieces(self):
        fn = self.lib.pns_pieces
        fn.argtypes = [
            ctypes.c_void_p, ctypes.c_uint64, ctypes.c_uint64,
            ctypes.c_uint32, ctypes.c_uint32,
            ctypes.POINTER(ctypes.c_uint64), ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_uint64), ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_size_t), ctypes.POINTER(ctypes.c_size_t),
        ]
        fn.restype = ctypes.c_int
        # Build a synthetic function block with a safe cut after ret (0x08) and a far bl (0x10)
        words = [
            0xD503201F,  # 0x00: nop
            0xD65F03C0,  # 0x04: ret  (cut candidate before 0x08)
            0xD503201F,  # 0x08: nop
            0xD65F03C0,  # 0x0c: ret  (cut candidate before 0x10)
            0x94000100,  # 0x10: bl +0x400 (far)
            0xD65F03C0,  # 0x14: ret
        ]
        img = bytearray(struct.pack(f'<{len(words)}I', *words))
        buf = (ctypes.c_char * len(img)).from_buffer(img)
        nc, nf = ctypes.c_size_t(0), ctypes.c_size_t(0)
        self.assertEqual(fn(buf, 0, len(img), 8, 64, None, 0, None, 0, ctypes.byref(nc), ctypes.byref(nf)), 0)
        self.assertEqual((nc.value, nf.value), (2, 1))
        carr = (ctypes.c_uint64 * nc.value)()
        farr = (ctypes.c_uint64 * (nf.value * 2))()
        self.assertEqual(fn(buf, 0, len(img), 8, 64, carr, nc.value, farr, nf.value, ctypes.byref(nc), ctypes.byref(nf)), 0)
        self.assertEqual(list(carr), [2, 4])
        self.assertEqual(list(farr), [0x10, 0x410])


if __name__ == '__main__':
    unittest.main()
