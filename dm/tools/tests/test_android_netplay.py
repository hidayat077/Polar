"""LAN play's saved choice to environment mapping, using the same plain JVM seam as other launcher settings tests."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SRC = REPO / 'android/app/src/main/java/dev/nxnative/android'
TEST = REPO / 'android/app/src/jvmtest/java/dev/nxnative/android/NetPlayJvmTest.java'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class NetPlay(unittest.TestCase):
    def test_lan_configuration(self):
        with tempfile.TemporaryDirectory(prefix='netplay_') as tmp:
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', tmp, str(SRC / 'NetPlayConfig.java'),
                            str(TEST)], check=True)
            result = subprocess.run(['java', '-cp', tmp, 'dev.nxnative.android.NetPlayJvmTest'], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('configuration checks passed', result.stdout)


if __name__ == '__main__':
    unittest.main()
