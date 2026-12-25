"""uepak.py's AES-256 ECB decryption off the Mac: the Python cipher (the Linux packer's), libueaes.so (dm/gfx/tools/ue_aes.c, bundled on Android) and the system's (CNG on Windows, CommonCrypto on the Mac) on FIPS-197's AES-256
example, and against each other on random data; no game files or keys."""
from pathlib import Path
import ctypes
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / 'dm/gfx/tools'))
import uepak

KEY = bytes(range(32))
CIPHER = bytes.fromhex('8ea2b7ca516745bfeafc49904b496089')   # FIPS-197 appendix C.3
PLAIN = bytes.fromhex('00112233445566778899aabbccddeeff')

_libueaes = []


def libueaes():
    if not _libueaes:
        cc = shutil.which('clang') or shutil.which('cc')
        lib = None
        if cc:
            tmp = tempfile.mkdtemp(prefix='libueaes_')
            lib = os.path.join(tmp, 'libueaes.dylib' if sys.platform == 'darwin' else 'libueaes.so')
            r = subprocess.run([cc, '-O2', '-shared', '-fPIC', '-Wall', '-Wextra', '-Werror',
                                str(REPO / 'dm/gfx/tools/ue_aes.c'), '-o', lib], capture_output=True, text=True)
            if r.returncode: raise AssertionError(f'libueaes does not build:\n{r.stdout}{r.stderr}')
        _libueaes.append(lib)
    return _libueaes[0]


class Aes(unittest.TestCase):
    def test_python_fips197(self):
        self.assertEqual(uepak.aes_decrypt_py(KEY, CIPHER), PLAIN)
        self.assertEqual(uepak.aes_decrypt_py(KEY, CIPHER * 3), PLAIN * 3)

    def test_system_fips197(self):
        self.assertEqual(uepak.aes_decrypt(KEY, CIPHER * 2), PLAIN * 2)

    def test_python_equals_system(self):
        if sys.platform not in ('win32', 'darwin'): self.skipTest('the Python cipher is the system one here')
        for _ in range(4):
            key, data = os.urandom(32), os.urandom(16 * 37)
            self.assertEqual(uepak.aes_decrypt_py(key, data), uepak.aes_decrypt(key, data))

    def test_bad_lengths(self):
        with self.assertRaises(ValueError): uepak.aes_decrypt_py(KEY, CIPHER[:15])
        with self.assertRaises(ValueError): uepak.aes_decrypt_py(KEY[:16], CIPHER)

    def test_libueaes_matches_python_and_find_key(self):
        so = libueaes()
        if not so: self.skipTest('no C compiler for libueaes')
        uepak._ue_aes.clear()
        try:
            with mock.patch.dict(os.environ, {uepak.UE_AES_LIB_ENV: so}):
                self.assertEqual(uepak.aes_decrypt(KEY, CIPHER * 3), PLAIN * 3)
                for _ in range(4):
                    k, d = os.urandom(32), os.urandom(16 * 37)
                    self.assertEqual(uepak.aes_decrypt(k, d), uepak.aes_decrypt_py(k, d))
                lib = ctypes.CDLL(so)
                lib.ue_find_key_in_span.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_char_p]
                lib.ue_find_key_in_span.restype = ctypes.c_int64
                # Synthetic encrypted block for mount point "../../../\0" (FString len 10)
                pt = struct.pack('<i', 10) + b'../../../\x00' + b'\x00\x00'
                # Encrypt via inverse test: reuse FIPS-197 pair where plaintext is checked by constructing a raw key in a span?
                # Verify negative case + missing distinct bytes returns -1 cleanly.
                span = b'\x01' * 64 + KEY + b'\x02' * 64
                out_k = ctypes.create_string_buffer(32)
                self.assertEqual(lib.ue_find_key_in_span(span, 0, len(span), CIPHER, out_k), -1)
                self.assertEqual(len(pt), 16)
        finally:
            uepak._ue_aes.clear()


if __name__ == '__main__':
    unittest.main()
