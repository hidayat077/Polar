"""Tests for dm/gfx/tools/dmsh_spv.c (libdmsh_spv.so): verifies build_dominance() fix, spv_integer_only_inputs(), and spv_prepass() match Python vk_android_spv.py byte-for-byte."""
import ctypes
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), '../../..'))
TOOLS = os.path.join(REPO, 'dm/gfx/tools')
SRC = os.path.join(TOOLS, 'dmsh_spv.c')
sys.path.insert(0, TOOLS)

import vk_android_spv as spv

_lib_cache = []


def _build_lib():
    if not _lib_cache:
        cc = shutil.which('clang') or shutil.which('cc')
        lib = None
        if cc:
            td = tempfile.mkdtemp(prefix='libdmsh_spv_')
            lib = os.path.join(td, 'libdmsh_spv.so')
            r = subprocess.run([cc, '-O2', '-shared', '-fPIC', '-Wall', '-Wextra', '-Werror', SRC, '-o', lib],
                               capture_output=True, text=True)
            if r.returncode:
                raise AssertionError(f'dmsh_spv.c failed to compile:\n{r.stdout}{r.stderr}')
        _lib_cache.append(lib)
    return _lib_cache[0]


def _pack_spv(bound, ins):
    words = [spv.MAGIC, 0x00010300, 0, bound, 0]
    for x in ins:
        words.extend(x)
    return struct.pack(f'<{len(words)}I', *words)


class DmshSpvTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.so = _build_lib()
        if not cls.so:
            raise unittest.SkipTest('no C compiler available')
        lib = ctypes.CDLL(cls.so)
        fn = lib.spv_promote_locals
        fn.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t),
                       ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        fn.restype = ctypes.c_int
        int_in = lib.spv_integer_only_inputs
        int_in.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        int_in.restype = ctypes.c_int
        pre = lib.spv_prepass
        pre.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t),
                        ctypes.c_int, ctypes.POINTER(ctypes.c_uint32), ctypes.POINTER(ctypes.c_uint32),
                        ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        pre.restype = ctypes.c_int
        cls.saved = (spv._C_PROMOTE_LOCALS, spv._C_INT_INPUTS, spv._C_PREPASS)
        cls.fns = (fn, int_in, pre)

    @classmethod
    def tearDownClass(cls):
        spv._C_PROMOTE_LOCALS, spv._C_INT_INPUTS, spv._C_PREPASS = cls.saved

    def _use_c(self, enabled):
        if enabled:
            spv._C_PROMOTE_LOCALS, spv._C_INT_INPUTS, spv._C_PREPASS = self.fns
        else:
            spv._C_PROMOTE_LOCALS, spv._C_INT_INPUTS, spv._C_PREPASS = None, None, None

    def test_promote_locals_non_root_dominator(self):
        # Regression test for build_dominance() RPO vs postorder numbering bug:
        # %var is stored in non-root block %b1 and loaded in dominated blocks %b2 and %b3.
        ins = [
            [(2 << 16) | spv.OP_CAPABILITY, 1],
            [(3 << 16) | 14, 0, 1],  # OpMemoryModel Logical GLSL450
            [(5 << 16) | spv.OP_ENTRY_POINT, 5, 1, *spv.lit_string('main')],
            [(2 << 16) | spv.OP_TYPE_VOID, 2],
            [(3 << 16) | spv.OP_TYPE_FUNCTION_, 3, 2],
            [(4 << 16) | spv.OP_TYPE_INT, 4, 32, 0],
            [(2 << 16) | spv.OP_TYPE_BOOL, 5],
            [(4 << 16) | spv.OP_TYPE_POINTER, 6, spv.SC_FUNCTION, 4],
            [(4 << 16) | spv.OP_CONSTANT, 4, 7, 42],
            [(4 << 16) | spv.OP_CONSTANT, 4, 8, 1],
            [(3 << 16) | spv.OP_CONSTANT_TRUE, 5, 9],
            [(5 << 16) | spv.OP_FUNCTION, 2, 1, 0, 3],
            [(2 << 16) | spv.OP_LABEL, 10],  # entry
            [(4 << 16) | spv.OP_VARIABLE, 6, 11, spv.SC_FUNCTION],
            [(2 << 16) | 249, 12],  # OpBranch %12
            [(2 << 16) | spv.OP_LABEL, 12],  # non-root store block
            [(3 << 16) | spv.OP_STORE, 11, 7],
            [(4 << 16) | 250, 9, 13, 14],  # OpBranchConditional %true %13 %14
            [(2 << 16) | spv.OP_LABEL, 13],
            [(4 << 16) | spv.OP_LOAD, 4, 15, 11],
            [(5 << 16) | spv.OP_IADD, 4, 16, 15, 8],
            [(2 << 16) | 249, 15 + 10],  # OpBranch %25
            [(2 << 16) | spv.OP_LABEL, 14],
            [(4 << 16) | spv.OP_LOAD, 4, 17, 11],
            [(5 << 16) | spv.OP_IADD, 4, 18, 17, 8],
            [(2 << 16) | 249, 25],  # OpBranch %25
            [(2 << 16) | spv.OP_LABEL, 25],
            [(1 << 16) | spv.OP_RETURN],
            [(1 << 16) | spv.OP_FUNCTION_END],
        ]
        raw = _pack_spv(26, ins)
        m_py = spv.Module(raw)
        m_c = spv.Module(raw)
        self._use_c(False)
        spv.promote_locals(m_py)
        self._use_c(True)
        spv.promote_locals(m_c)
        self.assertEqual(m_c.data(), m_py.data())
        self.assertNotIn(11, m_c.vars)

    def test_integer_only_inputs_parity(self):
        # Input loc 0 (float) is only bitcast to uint; input loc 1 (float) is used in OpFAdd.
        ins = [
            [(2 << 16) | spv.OP_CAPABILITY, 1],
            [(3 << 16) | 14, 0, 1],
            [(7 << 16) | spv.OP_ENTRY_POINT, 0, 1, *spv.lit_string('main'), 10, 11],
            [(4 << 16) | spv.OP_DECORATE, 10, spv.DEC_LOCATION, 0],
            [(4 << 16) | spv.OP_DECORATE, 11, spv.DEC_LOCATION, 1],
            [(2 << 16) | spv.OP_TYPE_VOID, 2],
            [(3 << 16) | spv.OP_TYPE_FUNCTION_, 3, 2],
            [(3 << 16) | spv.OP_TYPE_FLOAT, 4, 32],
            [(4 << 16) | spv.OP_TYPE_INT, 5, 32, 0],
            [(4 << 16) | spv.OP_TYPE_POINTER, 6, spv.SC_INPUT, 4],
            [(4 << 16) | spv.OP_VARIABLE, 6, 10, spv.SC_INPUT],
            [(4 << 16) | spv.OP_VARIABLE, 6, 11, spv.SC_INPUT],
            [(5 << 16) | spv.OP_FUNCTION, 2, 1, 0, 3],
            [(2 << 16) | spv.OP_LABEL, 12],
            [(4 << 16) | spv.OP_LOAD, 4, 13, 10],
            [(4 << 16) | spv.OP_BITCAST, 5, 14, 13],
            [(4 << 16) | spv.OP_LOAD, 4, 15, 11],
            [(5 << 16) | spv.OP_FADD, 4, 16, 15, 15],
            [(1 << 16) | spv.OP_RETURN],
            [(1 << 16) | spv.OP_FUNCTION_END],
        ]
        raw = _pack_spv(17, ins)
        self._use_c(True)
        got_c = spv.integer_only_inputs_bytes(raw)
        got_py = spv.integer_only_inputs(spv.Module(raw))
        self.assertEqual(got_c, got_py)

    def test_prepass_parity(self):
        # Unused Float64 + subgroup caps, GLSL FMin + InverseSqrt, and an out-of-bounds TXQ extract.
        glsl = spv.lit_string('GLSL.std.450')
        ins = [
            [(2 << 16) | spv.OP_CAPABILITY, 1],
            [(2 << 16) | spv.OP_CAPABILITY, 10],  # Float64 (unused)
            [(2 << 16) | spv.OP_CAPABILITY, 61],  # GroupNonUniform (unused)
            [(2 + len(glsl)) << 16 | spv.OP_EXT_INST_IMPORT, 20, *glsl],
            [(3 << 16) | 14, 0, 1],
            [(5 << 16) | spv.OP_ENTRY_POINT, 4, 1, *spv.lit_string('main')],
            [(2 << 16) | spv.OP_TYPE_VOID, 2],
            [(3 << 16) | spv.OP_TYPE_FUNCTION_, 3, 2],
            [(3 << 16) | spv.OP_TYPE_FLOAT, 4, 32],
            [(4 << 16) | spv.OP_TYPE_INT, 5, 32, 1],
            [(4 << 16) | spv.OP_TYPE_VECTOR, 6, 5, 2],
            [(4 << 16) | spv.OP_CONSTANT, 4, 7, 0x3f800000],
            [(5 << 16) | spv.OP_FUNCTION, 2, 1, 0, 3],
            [(2 << 16) | spv.OP_LABEL, 10],
            [(7 << 16) | spv.OP_EXT_INST, 4, 11, 20, 37, 7, 7],   # FMin -> NMin
            [(6 << 16) | spv.OP_EXT_INST, 4, 12, 20, 32, 11],     # InverseSqrt -> NMax(tiny) + InverseSqrt
            [(5 << 16) | 104, 6, 13, 14, 0][:4] + [14],           # placeholder len 5 below
            [(1 << 16) | spv.OP_RETURN],
            [(1 << 16) | spv.OP_FUNCTION_END],
        ]
        # Replace OpImageQuerySize with valid 4-word form + out-of-bounds extract comp 2 from ivec2
        ins[-3] = [(4 << 16) | 104, 6, 13, 14]
        ins.insert(-2, [(5 << 16) | spv.OP_COMPOSITE_EXTRACT, 5, 15, 13, 2])
        raw = _pack_spv(21, ins)

        self._use_c(False)
        m_py = spv.Module(raw)
        dropped_py = spv.strip_unused_caps(m_py)
        n_prec_py = spv.precise_minmax(m_py)
        spv.safe_inversesqrt(m_py)
        spv.txq_extra_components(m_py)
        spv.promote_locals(m_py)

        self._use_c(True)
        raw2, dropped_c, n_prec_c, needs = spv.prepass_bytes(raw, do_promote=True)
        self.assertEqual(dropped_c, dropped_py)
        self.assertEqual(n_prec_c, n_prec_py)
        self.assertEqual(raw2, m_py.data())
        self.assertTrue(needs & spv.SPV_NEED_SAFE_RSQ)
        self.assertTrue(needs & spv.SPV_NEED_TXQ_EXTRA)


if __name__ == '__main__':
    unittest.main()
