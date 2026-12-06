"""Per-game on-screen controller layout model and launcher/host integration tests."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SRC = REPO / 'android/app/src/main/java/dev/nxnative/android'
SPEC = SRC / 'TouchLayoutSpec.java'
TEST = REPO / 'android/app/src/jvmtest/java/dev/nxnative/android/TouchLayoutSpecJvmTest.java'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class TouchLayoutSpecJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SPEC), str(TEST)],
                           check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', d, 'dev.nxnative.android.TouchLayoutSpecJvmTest'],
                               capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


class Integration(unittest.TestCase):
    def test_touch_controls_guards_native_calls_for_preview(self):
        tc = (SRC / 'TouchControls.java').read_text(encoding='utf-8')
        self.assertEqual(len(re.findall(r'\bNative\.note\s*\(', tc)), 1, 'Native.note must only go through guarded note() helper')
        self.assertIn('if (input) Native.note(', tc)
        self.assertIn('void setPreviewMode(boolean on)', tc)
        self.assertIn('void setTitleId(String id)', tc)

    def test_wiring_across_screens(self):
        ga = (SRC / 'GameActivity.java').read_text(encoding='utf-8')
        gs = (SRC / 'GameSettings.java').read_text(encoding='utf-8')
        ma = (SRC / 'MainActivity.java').read_text(encoding='utf-8')
        pr = (SRC / 'Prefs.java').read_text(encoding='utf-8')
        tc = (SRC / 'TouchControls.java').read_text(encoding='utf-8')
        self.assertIn('controls.setTitleId(id);', ga)
        self.assertIn('controls.setTouchscreen(Prefs.touchscreen(this));', ga)
        self.assertIn('TouchLayoutUi.forGame(a, g, again)', gs)
        self.assertIn('TouchLayoutUi.forGlobalSettings(this, null)', ma)
        self.assertIn('"Game touchscreen"', ma)
        self.assertIn('getBoolean("touchscreen", true)', pr)
        self.assertIn('void setTouchscreen(boolean on)', tc)
        self.assertIn('Prefs.touchscreen(ctx, v)', tc)
        self.assertIn('RSTICK_TOUCHPAD', tc)
        self.assertIn('RSTICK_FLOATING', tc)
        self.assertIn('MODE_TOGGLE', tc)
        self.assertIn('MODE_TURBO', tc)
        self.assertIn('LSTICK_FLOATING', tc)
        self.assertIn('autoRunLock', tc)
        self.assertIn('sendSynthCam(', tc)
        self.assertIn('"Right stick"', tc)
        tl = (SRC / 'TouchLayoutUi.java').read_text(encoding='utf-8')
        self.assertIn('pickLeftStickMode(', tl)
        self.assertIn('pickRightStickMode(', tl)
        self.assertIn('editCameraSens(', tl)
        ov = (SRC / 'Overlay.java').read_text(encoding='utf-8')
        self.assertIn('overlayCompact', ov)
        self.assertIn('overlayPos', ov)
        vp = (REPO / 'dm/gfx/vk_android/vka_present.c').read_text(encoding='utf-8')
        self.assertIn('OVL_SLOTS = 4', vp)


if __name__ == '__main__':
    unittest.main()
