# Mewgenics (04009B802881A000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
_MEW_WIDE = 45        # OBS_MEW_WIDE in dm/host/dm.h

# Mewgenics 1.1.21220 main: the view follows a picture wider than 16:9 (Game settings > Aspect ratio /
# Screen shape; dm/host/android/mew_wide.c, GPL-3.0-or-later). Ten observation gates (six kinds) on
# the logical aspect divisions of the video setup's render-size fit and on the window size itself: the
# getter (main+0xa45920, returning
# the fitted render size) divides logical height/width at main+0xa45978 (`fdiv d4,d1,d0`, kind 0, the
# dividend d1 scaled) and logical width/height at main+0xa459a8 (`fdiv d0,d0,d1`, kind 1, the divisor
# d1 scaled); the resize handler (main+0xa43ab0) does the same at main+0xa43b28/main+0xa43b58 for the
# render size and again at main+0xa43ba0/main+0xa43bdc for the logical rect it publishes. The logical
# aspect is the window's own (the app struct's +0xc10/+0xc14) when the size flag at +0xbc7 is clear and
# the logical size fields (+0xbd0/+0xbd8) when it is set; either way the gates adjust only the aspect
# register, only when DM_VK_PICTURE_ASPECT is wider than 16:9 and the ratio is the frame's (16:9 or its
# 1.6 neighbour, in proportion). The render scale (+0xc18) and the scale factors keep their shipped
# form (Hor+). The framebuffer follows the created SDL window, so the window size is widened too: the
# height selection just before the window creation (main+0xa42454, `csel w2,w9,w8,lt` before the
# SDL_CreateWindow call, kind 2: the already-selected width in w1 widened to the selected height *
# picture on a frame shape) and the init's packed window-size store (main+0xa42358, kind 3:
# the 1920x1080 packed in x8 widened the same way), so the guest swapchain's extent and the fields the
# fit reads both carry the picture's shape. The rendering viewport is laid out at the logical size
# fields (+0xbd0/+0xbd8, the constructor's 1280.0/720.0 defaults at main+0x7b2e4c/main+0x7b2e58), so
# kind 4 widens the 1280.0 store the same way; and the viewport is the window times the render scale
# (+0xc18: the host perf patch's 0.75 default on Android, loader.c mew_perf_apply), so kind 5 restores
# that default to 1.0 on a wider picture (an explicit DM_MEW_SCALE value is kept), letting the
# viewport fill the widened window. The guest-Vulkan present then needs no bars. The original words
# are position independent and checked by the rewriter. (The fit divisions alone did not take effect
# on device -- the 2026-12-11 run at Screen shape 20:9 never executed them: no callback log and a
# pillarboxed 16:9 picture, the guest swapchain stayed at the created window's 1920x1080 -- and
# widening the window alone left the 16:9 logical rect anchored at the left of the wider framebuffer
# with the viewport covering only its left-top 75%, seen on device the same day.)
OBS = {
    '2b5b50dd34e74ff21c7488a7507523bd': [
        (0xa45978, _MEW_WIDE | 1 << 8, '1e601824', 'render-size fit: logical height/width division (fdiv d4,d1,d0) in the getter; dividend d1 scaled by 16:9 over the picture shape'),
        (0xa459a8, _MEW_WIDE | 1 << 8 | 1 << 13, '1e611800', 'render-size fit: logical width/height division (fdiv d0,d0,d1) in the getter; divisor d1 adjusted so the ratio becomes the picture shape'),
        (0xa43b28, _MEW_WIDE | 1 << 8, '1e601824', 'resize: logical height/width division (fdiv d4,d1,d0) for the render size; dividend d1 scaled by 16:9 over the picture shape'),
        (0xa43b58, _MEW_WIDE | 1 << 8 | 1 << 13, '1e611800', 'resize: logical width/height division (fdiv d0,d0,d1) for the render size; divisor d1 adjusted so the ratio becomes the picture shape'),
        (0xa43ba0, _MEW_WIDE | 1 << 8, '1e601824', 'resize: logical height/width division (fdiv d4,d1,d0) for the logical rect; dividend d1 scaled by 16:9 over the picture shape'),
        (0xa43bdc, _MEW_WIDE | 1 << 8 | 1 << 13, '1e611800', 'resize: logical width/height division (fdiv d0,d0,d1) for the logical rect; divisor d1 adjusted so the ratio becomes the picture shape'),
        (0xa42454, _MEW_WIDE | 1 << 8 | 2 << 13, '1a88b122', 'window creation height selection (csel w2,w9,w8,lt before bl SDL_CreateWindow, selected width in w1); width widened to selected height * picture shape on a frame shape'),
        (0xa42358, _MEW_WIDE | 8 << 8 | 3 << 13, 'f9060a68', 'init window-size store (str x8,[x19,#0xc10], packed 1920x1080); width half widened to height * picture shape on a frame shape'),
        (0x7b2e4c, _MEW_WIDE | 8 << 8 | 4 << 13, 'f905ea68', 'constructor logical width store (str x8,[x19,#0xbd0], 1280.0 double beside the 720.0 height at +0xbd8); width widened to the picture shape'),
        (0xa422c4, _MEW_WIDE | 8 << 8 | 5 << 13, 'f9060e68', 'render-scale store (str x8,[x19,#0xc18]); the 0.75 perf default restored to 1.0 so the viewport fills the widened window'),
    ],
}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md): what, its binding now, the loosest it could have (goal),
# purpose, why; blocked or kept: why the gap stays open (cannot close yet, or left open on purpose); checked: what was checked on game files (else a judgement)
BINDING = [
    {'what': 'logical aspect: the view follows a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape)',
     'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'Nicalis\' video setup fits the render size to the window (app +0xc10/+0xc14, 1920x1080) times its render scale (+0xc18) at the logical aspect (the window\'s own, or the logical size fields +0xbd0/+0xbd8 when the +0xbc7 flag is set): the getter (main+0xa45920) and the resize handler (main+0xa43ab0) divide logical height/width and width/height for the fit, the framebuffer follows the created SDL window, and the rendering viewport is laid out at the logical size fields the constructor defaults to 1280x720 (+0xbd0/+0xbd8 at main+0x7b2e4c), so the gates widen the fit\'s aspect registers, the selected window width before SDL_CreateWindow (main+0xa42454), the init\'s packed window-size store (main+0xa42358) and that logical width default on a frame ratio; the render scale and the scale factors keep their shipped form (Hor+, the vertical logical extent kept), and the guest-Vulkan present needs no bars',
     'blocked': 'one build on hand; the divisions could be found by function fingerprint (the render-size fit\'s logical aspect divisions in the getter and the resize handler)',
     'checked': 'disassembled in 1.1.21220 main 2b5b50dd34e74ff21c7488a7507523bd, read in place from the user .nup: the app struct init (window +0xc10/+0xc14, render scale +0xc18, MSAA +0xc24 at main+0xa42260; the packed 1920x1080 store at main+0xa42358), the window creation (main+0xa423e0: the width/height selections at main+0xa42440/+0xa42454 from the fields or the SDL globals, then SDL_CreateWindow), the render-size getter (main+0xa45920: logical divisions at main+0xa45978/+0xa459a8, fitted size returned packed), the resize handler (main+0xa43ab0: the same divisions at main+0xa43b28/+0xa43b58, the logical-rect divisions at main+0xa43ba0/+0xa43bdc, offsets and the publish of the sizes), and the guest-Vulkan present\'s aspect-fit (vka_guest.c), and the app constructor\'s logical size defaults (1280.0 at +0xbd0 stored at main+0x7b2e4c, 720.0 at +0xbd8). The first attempt gated only the fit divisions; the 2026-12-11 device run at Screen shape 20:9 never executed them (no callback log; the guest swapchain stayed at the created window\'s 1920x1080 and the picture pillarboxed), so the window sites were added; widening the window alone then left the 16:9 logical rect anchored at the left of the wider framebuffer (dark right side on device the same day), so the logical width default gate was added. On-device check pending'},
]
