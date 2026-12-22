"""Unit tests for scripts/test_ondevice_shaders.py (no game dump or .NET required).

Pins down the checks that catch APK-only shader preparation failures:
  - audit_build() catches unexcused failures under DMSH_VK_REQUIRE_ALL=1 (Ys X 8aa74780ca24ff4c case)
    and excuses '-' entries only when vk_delta.tsv matches the current DMSH_VK_CHAIN
  - scan_pkg_records() catches shifted CS_MAGIC inside BTCDBTCD compute records while ignoring
    valid records and empty DM_SPLIT_SELECTED records
  - same_map() / absent_optional() mirror ShaderLibs.java
  - select_smoke_keys() always includes failed keys, flagged pkg keys, all stages, large/shared
    compute shaders, and deterministic samples
  - build_ondevice_env() mirrors PackService.java's environment variables
"""
import io
import json
import os
import struct
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / 'scripts'))
sys.path.insert(0, str(REPO / 'dm/gfx/tools'))
import test_ondevice_shaders as sim  # noqa: E402
import vk_android_delta  # noqa: E402
import pack_android  # noqa: E402


def make_btcd_record(code, ctl=None):
    if ctl is None:
        ctl = sim.CTL_MAGIC + b'\x00' * 0x44
    hdr = bytearray(0x38)
    hdr[:8] = sim.BTCD_MAGIC
    struct.pack_into('<II', hdr, 0x28, len(ctl), len(code))
    return bytes(hdr) + code + ctl


def make_game_dir(root, map_rows, facts=None, optional=None, seen=None, delta_rows=None, delta_ver=None):
    gdir = Path(root) / '0100000000000001'
    gdir.mkdir(parents=True, exist_ok=True)
    (gdir / 'game.tsv').write_text('title_id\t0100000000000001\n', encoding='utf-8')
    map_text = '# comment header\npackage\tindex\tstage\tdm_ctl_sha16\tsource\n' + ''.join(
        f'{pkg}\t{idx}\t{st}\t{key}\t{src}\n' for pkg, idx, st, key, src in map_rows
    )
    (gdir / 'shader_map.tsv').write_text(map_text, encoding='utf-8')
    if facts is not None:
        ft = '# facts\n' + ''.join(f'{k}\t{json.dumps(v)}\n' for k, v in facts.items())
        (gdir / 'shader_facts.tsv').write_text(ft, encoding='utf-8')
    if optional is not None:
        (gdir / 'shader_optional.tsv').write_text(''.join(f'{k}\n' for k in optional), encoding='utf-8')
    if seen is not None:
        (gdir / 'shader_seen.tsv').write_text(''.join(f'{k}\t{st}\n' for k, st in seen), encoding='utf-8')
    if delta_rows is not None:
        text = vk_android_delta.format_manifest(delta_ver or sim.vk_chain(), '0100000000000001', '000000000000', delta_rows)
        (gdir / 'vk_delta.tsv').write_text(text, encoding='utf-8')
    return gdir


def write_build_summary(shaders_dir, rows, game_id='0100000000000001', inputs='000000000000'):
    lib_dir = Path(shaders_dir) / 'lib' / f'v-{sim.vk_chain()}'
    lib_dir.mkdir(parents=True, exist_ok=True)
    (lib_dir / '_vk_build.json').write_text(json.dumps(rows), encoding='utf-8')
    (lib_dir / 'dmsh_vk.lib').write_bytes(b'stub')
    (lib_dir / 'inputs.tsv').write_text(f'game\t{game_id}\ninputs\t{inputs}\n', encoding='utf-8')
    return lib_dir


class AuditTests(unittest.TestCase):
    def test_catches_unexcused_failure_like_ysx(self):
        with tempfile.TemporaryDirectory() as d:
            map_rows = [
                ('cs_main.bin', 0, 'compute', '8aa74780ca24ff4c', 'main#GLSLC@0x9d56a4'),
                ('ps_main.bin', 0, 'pixel', '1111111111111111', 'main#GLSLC@0x100'),
            ]
            gdir = make_game_dir(d, map_rows)
            sdir = Path(d) / 'android-shaders'
            pkg = sdir / 'pkg'
            pkg.mkdir(parents=True)
            (pkg / 'cs_main.bin').write_bytes(make_btcd_record(sim.CS_MAGIC + b'\x00' * 0x20))
            (pkg / 'ps_main.bin').write_bytes(make_btcd_record(sim.GFX_MAGIC + b'\x00' * 0x20))
            (sdir / 'shader_map.tsv').write_text((gdir / 'shader_map.tsv').read_text(encoding='utf-8'), encoding='utf-8')
            write_build_summary(sdir, [
                {'key': '8aa74780ca24ff4c', 'st': 'translation failed', 'err': 'IndexOutOfRangeException'},
                {'key': '1111111111111111', 'st': 'ok', 'err': ''},
            ])
            rep = sim.audit_build(gdir, sdir)
            self.assertFalse(rep['ok'])
            self.assertEqual(len(rep['unexcused_failures']), 1)
            self.assertEqual(rep['unexcused_failures'][0]['key'], '8aa74780ca24ff4c')
            self.assertTrue(any('DMSH_VK_REQUIRE_ALL=1 FAIL' in e for e in rep['errors']))

    def test_excuses_manifest_dash_for_matching_chain_only(self):
        with tempfile.TemporaryDirectory() as d:
            map_rows = [('cs_main.bin', 0, 'compute', '8aa74780ca24ff4c', 'main#GLSLC@0x100')]
            gdir = make_game_dir(d, map_rows, delta_rows={'8aa74780ca24ff4c': '-'})
            sdir = Path(d) / 'android-shaders'
            pkg = sdir / 'pkg'
            pkg.mkdir(parents=True)
            (pkg / 'cs_main.bin').write_bytes(make_btcd_record(sim.CS_MAGIC + b'\x00' * 0x20))
            (sdir / 'shader_map.tsv').write_text((gdir / 'shader_map.tsv').read_text(encoding='utf-8'), encoding='utf-8')
            write_build_summary(sdir, [{'key': '8aa74780ca24ff4c', 'st': 'translation failed', 'err': 'boom'}])
            # matching chain -> excused (only warnings, no DMSH_VK_REQUIRE_ALL error)
            rep = sim.audit_build(gdir, sdir)
            self.assertFalse(any('DMSH_VK_REQUIRE_ALL=1 FAIL' in e for e in rep['errors']))
            self.assertEqual(rep['excused_failures'], ['8aa74780ca24ff4c'])
            # stale chain -> NOT excused
            stale = vk_android_delta.format_manifest('000000000000', '0100000000000001', '000000000000', {'8aa74780ca24ff4c': '-'})
            (gdir / 'vk_delta.tsv').write_text(stale, encoding='utf-8')
            rep2 = sim.audit_build(gdir, sdir)
            self.assertTrue(any('DMSH_VK_REQUIRE_ALL=1 FAIL' in e for e in rep2['errors']))

    def test_scan_pkg_detects_shifted_cs_magic_and_skips_empty_records(self):
        with tempfile.TemporaryDirectory() as d:
            map_rows = [
                ('cs_main.bin', 0, 'compute', 'aaaaaaaaaaaaaaaa', 'main#0'),
                ('cs_main.bin', 1, 'compute', 'bbbbbbbbbbbbbbbb', 'main#1'),
                ('cs_main.bin', 2, 'compute', 'cccccccccccccccc', 'main#2'),
            ]
            gdir = make_game_dir(d, map_rows)
            pkg = Path(d) / 'pkg'
            pkg.mkdir()
            shifted_code = (b'\x2e\xbd\x3b\xb3' * (0x180 // 4)) + sim.CS_MAGIC + b'\x00' * 0x40
            (pkg / 'cs_main.bin').write_bytes(
                make_btcd_record(sim.CS_MAGIC + b'\x00' * 0x20)
                + make_btcd_record(shifted_code)
                + make_btcd_record(b'', ctl=b'')
            )
            issues, meta = sim.scan_pkg_records(pkg, gdir)
            self.assertEqual(len(issues), 1)
            self.assertEqual(issues[0]['kind'], 'shifted_cs_magic')
            self.assertEqual(issues[0]['key'], 'bbbbbbbbbbbbbbbb')
            self.assertIn('+0x180', issues[0]['detail'])
            self.assertTrue(meta['cccccccccccccccc']['empty'])

    def test_same_map_and_absent_optional_parity(self):
        with tempfile.TemporaryDirectory() as d:
            map_rows = [
                ('vs_main.bin', 0, 'vertex', '1111111111111111', 'main#0'),
                ('ps_main.bin', 0, 'pixel', '2222222222222222', 'main#1'),
            ]
            gdir = make_game_dir(d, map_rows, optional=['2222222222222222'])
            split_map = Path(d) / 'split_map.tsv'
            split_map.write_text('# different comment\npackage\tindex\tstage\tdm_ctl_sha16\tsource\nvs_main.bin\t0\tvertex\t1111111111111111\tmain#0\nps_main.bin\t0\tpixel\t2222222222222222\tmain#1\n', encoding='utf-8')
            self.assertTrue(sim.same_map(gdir / 'shader_map.tsv', split_map))
            # missing optional key is allowed
            split_map.write_text('package\tindex\tstage\tdm_ctl_sha16\tsource\nvs_main.bin\t0\tvertex\t1111111111111111\tmain#0\n', encoding='utf-8')
            self.assertFalse(sim.same_map(gdir / 'shader_map.tsv', split_map))
            self.assertEqual(sim.absent_optional(gdir, split_map), ['2222222222222222'])
            # extra unknown key is rejected
            split_map.write_text('package\tindex\tstage\tdm_ctl_sha16\tsource\nvs_main.bin\t0\tvertex\t1111111111111111\tmain#0\nps_main.bin\t0\tpixel\t3333333333333333\tmain#x\n', encoding='utf-8')
            self.assertIsNone(sim.absent_optional(gdir, split_map))

    def test_select_smoke_keys_covers_priority_and_is_deterministic(self):
        with tempfile.TemporaryDirectory() as d:
            map_rows = [
                ('vs_other.bin', i, 'vertex', f'{i:016x}', f'v{i}') for i in range(1, 20)
            ] + [
                ('cs_main.bin', 0, 'compute', 'fa11ed0000000001', 'c0'),
                ('cs_main.bin', 1, 'compute', '5a4ed00000000002', 'c1'),
                ('ps_other.bin', 0, 'pixel', 'p15e100000000003'.replace('p', 'a').replace('s', 'b'), 'p0'),
            ]
            ps_key = map_rows[-1][3]
            gdir = make_game_dir(d, map_rows, facts={'5a4ed00000000002': {'local': [128, 1, 1], 'shared': 32256}})
            sdir = Path(d) / 'android-shaders'
            lib_dir = write_build_summary(sdir, [{'key': 'fa11ed0000000001', 'st': 'translation failed', 'err': 'err'}])
            k1 = sim.select_smoke_keys(gdir, lib_dir=lib_dir, sample_size=10)
            k2 = sim.select_smoke_keys(gdir, lib_dir=lib_dir, sample_size=10)
            self.assertEqual(k1, k2)
            self.assertIn('fa11ed0000000001', k1)
            self.assertIn('5a4ed00000000002', k1)
            self.assertIn(ps_key, k1)

    def test_build_ondevice_env_matches_packservice(self):
        env = sim.build_ondevice_env('0100BAC01E57E000', '/x/libdmsh_xlate.so', '/usr/lib64/libSPIRV-Tools-shared.so', '/tmp/res', procs=3, xlate_j=2, batch=64)
        self.assertEqual(env['DM_GAME'], '0100BAC01E57E000')
        self.assertEqual(env['XLATE'], '/x/libdmsh_xlate.so')
        self.assertEqual(env['SPIRV_VAL'], '/usr/lib64/libSPIRV-Tools-shared.so')
        self.assertEqual(env['DMSH_VK_RESULTS'], '/tmp/res')
        self.assertEqual(env['DMSH_VK_REQUIRE_ALL'], '1')
        self.assertEqual(env['DMSH_VK_PROCS'], '3')
        self.assertEqual(env['DMSH_VK_XLATE_J'], '2')
        self.assertEqual(env['DMSH_VK_BATCH'], '64')

    def test_pack_android_passive_warning(self):
        class _G:
            id = '0100000000000001'
            def __init__(self, d): self.dir = Path(d)
        with tempfile.TemporaryDirectory() as d:
            gdir = make_game_dir(d, [('cs_main.bin', 0, 'compute', '8aa74780ca24ff4c', 'main#0')])
            lib_dir = write_build_summary(Path(d) / 'android-shaders', [{'key': '8aa74780ca24ff4c', 'st': 'translation failed', 'err': 'IndexOutOfRangeException'}])
            buf = io.StringIO()
            with redirect_stdout(buf):
                pack_android.warn_ondevice_failures(_G(gdir), lib_dir, sim.vk_chain())
            out = buf.getvalue()
            self.assertIn('[RED] on-device warning: 1 of 1', out)
            self.assertIn('DMSH_VK_REQUIRE_ALL=1', out)
            self.assertIn('8aa74780ca24ff4c', out)


if __name__ == '__main__':
    unittest.main()
