"""DlcList (android/app/.../DlcList.java) on the JVM: the add-on index from a DLC title ID and back, and the DlcUi wiring that uses it."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SRC = REPO / 'android/app/src/main/java/dev/nxnative/android'
TEST = REPO / 'android/app/src/jvmtest/java/dev/nxnative/android/DlcJvmTest.java'


class Dlc(unittest.TestCase):
    def test_wiring(self):
        ui = (SRC / 'DlcUi.java').read_text(encoding='utf-8')
        self.assertIn('DlcList.indexOf(app, p.titleId)', ui)
        self.assertIn('DlcList.hex(DlcList.titleIdOf(app, idx))', ui)
        self.assertIn('out.sort((x, y) -> Integer.compare(x.index, y.index))', ui)
        self.assertIn('Ui.confirmDanger(a, e.importedFile.getName()', ui)

    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='dlc_') as tmp:
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', tmp, str(SRC / 'DlcList.java'), str(TEST)],
                           check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', tmp, 'dev.nxnative.android.DlcJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
