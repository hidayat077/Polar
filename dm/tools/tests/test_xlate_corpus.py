"""Unit tests for scripts/xlate_corpus.py (WU-7.0.3 nxnative ledger & Layer B corpus extractor)."""
from pathlib import Path
import struct
import sys
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / 'scripts'))
import xlate_corpus as xc  # noqa: E402


def make_synthetic_nvn2_record(tag: bytes) -> bytes:
    code = bytearray(b'\x00' * 0x90)
    code[0:4] = b'\x78\x56\x34\x12'
    code[4:4 + len(tag)] = tag
    ctl = bytearray(0xC0)
    struct.pack_into('<II', ctl, 0x00, xc.NVN2_CTL_MAGIC, xc.NVN2_CTL_VER)
    struct.pack_into('<I', ctl, 0x38, 0x90)  # inst_len
    struct.pack_into('<II', ctl, 0x40, 0x90, 0x90)  # empty c1
    rec = bytearray(0x38 + len(code) + len(ctl))
    rec[0:8] = xc.BTCDBTCD
    struct.pack_into('<2I', rec, 0x28, len(ctl), len(code))
    rec[0x38:0x38 + len(code)] = code
    rec[0x38 + len(code):] = ctl
    return bytes(rec)


class NxnativeMatrixTests(unittest.TestCase):
    def test_all_193_shader_markers_map_to_work_units(self):
        rows = xc.extract_nxnative_matrix()
        shader_rows = [r for r in rows if r['scope'] == 'shader']
        spv_rows = [r for r in rows if r['scope'] == 'spv_gen']
        self.assertEqual(len(shader_rows), 193)
        self.assertEqual(len({r['file'] for r in shader_rows}), 52)
        self.assertEqual(len(spv_rows), 2)
        for r in rows:
            self.assertTrue(r['wu'].startswith('WU-7.'))
            self.assertTrue(r['target_crate'].startswith('polar-xlate-'))
            self.assertEqual(r['status'], 'PENDING')

    def test_matrix_tsv_write_is_deterministic(self):
        rows = xc.extract_nxnative_matrix()
        with tempfile.TemporaryDirectory() as d:
            out = Path(d) / 'nxnative_matrix.tsv'
            xc.write_nxnative_matrix(rows, out)
            lines = out.read_text(encoding='utf-8').splitlines()
            self.assertEqual(len(lines), len(rows) + 1)
            self.assertEqual(lines[0], 'id\tscope\tfile\tline\twu\ttarget_crate\tstatus\tsnippet')
            self.assertEqual(len(lines[1].split('\t')), 8)


class CorpusExtractorTests(unittest.TestCase):
    def test_iter_pkg_records_and_nvn2_job_extraction(self):
        r0 = make_synthetic_nvn2_record(b'alpha')
        r1 = make_synthetic_nvn2_record(b'beta!')
        with tempfile.TemporaryDirectory() as d:
            pkg = Path(d) / 'cs_test.bin'
            pkg.write_bytes(r0 + r1)
            parsed = list(xc.iter_pkg_records(pkg))
            self.assertEqual(len(parsed), 2)
            key0 = xc.record_key(parsed[0][1])
            key1 = xc.record_key(parsed[1][1])
            self.assertIsNotNone(key0)
            self.assertNotEqual(key0, key1)

            code_out = Path(d) / f'{key0}.bin'
            job = xc.build_job_from_record(key0, 'cs', parsed[0][1], {'local': [32, 1, 1]}, code_out)
            self.assertIsNotNone(job)
            self.assertEqual(job['arch'], 'sm86')
            self.assertEqual(job['subgroup_size'], 64)
            self.assertEqual(job['ssbo_align'], 64)
            self.assertEqual(job['gather_bias'], 8)
            self.assertEqual(job['local'], [32, 1, 1])
            self.assertTrue(code_out.is_file())

    def test_stratified_sample_is_deterministic_and_balanced(self):
        cands = [
            {'key': f'k_{s}_{i}', 'stage': s, 'arch': 'maxwell', 'has_facts': i % 2 == 0, 'has_c1': i % 3 == 0, 'code_len': 512 + i * 64}
            for s in ('vs', 'ps', 'cs')
            for i in range(20)
        ]
        a = xc.stratified_sample(cands, 15, seed=42)
        b = xc.stratified_sample(cands, 15, seed=42)
        self.assertEqual([x['key'] for x in a], [x['key'] for x in b])
        self.assertEqual(len(a), 15)
        self.assertEqual({x['stage'] for x in a}, {'vs', 'ps', 'cs'})


if __name__ == '__main__':
    unittest.main()
