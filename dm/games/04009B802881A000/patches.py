# Mewgenics (04009B802881A000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
_MEW_WIDE = 45        # OBS_MEW_WIDE in dm/host/dm.h

# Mewgenics 1.1.21220 main: the view follows a picture wider than 16:9 (Game settings > Aspect ratio /
# Screen shape; dm/host/android/mew_wide.c, GPL-3.0-or-later). Six observation gates (two kinds) on the
# logical aspect divisions of the video setup's render-size fit: the getter (main+0xa45920, returning
# the fitted render size) divides logical height/width at main+0xa45978 (`fdiv d4,d1,d0`, kind 0, the
# dividend d1 scaled) and logical width/height at main+0xa459a8 (`fdiv d0,d0,d1`, kind 1, the divisor
# d1 scaled); the resize handler (main+0xa43ab0) does the same at main+0xa43b28/main+0xa43b58 for the
# render size and again at main+0xa43ba0/main+0xa43bdc for the logical rect it publishes. The logical
# aspect is the window's own (the app struct's +0xc10/+0xc14) when the size flag at +0xbc7 is clear and
# the logical size fields (+0xbd0/+0xbd8) when it is set; either way the gates adjust only the aspect
# register, only when DM_VK_PICTURE_ASPECT is wider than 16:9 and the ratio is the frame's (16:9 or its
# 1.6 neighbour, in proportion). The window size, the render scale (+0xc18) and the scale factors keep
# their shipped form (Hor+); the guest-Vulkan present then aspect-fits the widened framebuffer into the
# phone window (vka_guest.c) with no stretch. The original words are position independent and checked
# by the rewriter.
OBS = {
    '2b5b50dd34e74ff21c7488a7507523bd': [
        (0xa45978, _MEW_WIDE | 1 << 8, '1e601824', 'render-size fit: logical height/width division (fdiv d4,d1,d0) in the getter; dividend d1 scaled by 16:9 over the picture shape'),
        (0xa459a8, _MEW_WIDE | 1 << 8 | 1 << 13, '1e611800', 'render-size fit: logical width/height division (fdiv d0,d0,d1) in the getter; divisor d1 adjusted so the ratio becomes the picture shape'),
        (0xa43b28, _MEW_WIDE | 1 << 8, '1e601824', 'resize: logical height/width division (fdiv d4,d1,d0) for the render size; dividend d1 scaled by 16:9 over the picture shape'),
        (0xa43b58, _MEW_WIDE | 1 << 8 | 1 << 13, '1e611800', 'resize: logical width/height division (fdiv d0,d0,d1) for the render size; divisor d1 adjusted so the ratio becomes the picture shape'),
        (0xa43ba0, _MEW_WIDE | 1 << 8, '1e601824', 'resize: logical height/width division (fdiv d4,d1,d0) for the logical rect; dividend d1 scaled by 16:9 over the picture shape'),
        (0xa43bdc, _MEW_WIDE | 1 << 8 | 1 << 13, '1e611800', 'resize: logical width/height division (fdiv d0,d0,d1) for the logical rect; divisor d1 adjusted so the ratio becomes the picture shape'),
    ],
}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md): what, its binding now, the loosest it could have (goal),
# purpose, why; blocked or kept: why the gap stays open (cannot close yet, or left open on purpose); checked: what was checked on game files (else a judgement)
BINDING = [
    {'what': 'logical aspect: the view follows a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape)',
     'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'Nicalis\' video setup fits the render size to the window (app +0xc10/+0xc14, 1920x1080) times its render scale (+0xc18) at the logical aspect (the window\'s own, or the logical size fields +0xbd0/+0xbd8 when the +0xbc7 flag is set): the getter (main+0xa45920) and the resize handler (main+0xa43ab0) both divide logical height/width and width/height for the fit, and the gates adjust only those aspect registers on a frame ratio, so the window size, the render scale and the scale factors keep their shipped form (Hor+, the vertical logical extent kept); the guest-Vulkan present aspect-fits the widened framebuffer with no stretch',
     'blocked': 'one build on hand; the divisions could be found by function fingerprint (the render-size fit\'s logical aspect divisions in the getter and the resize handler)',
     'checked': 'disassembled in 1.1.21220 main 2b5b50dd34e74ff21c7488a7507523bd, read in place from the user .nup: the app struct init (window +0xc10/+0xc14, render scale +0xc18, MSAA +0xc24 at main+0xa42260), the render-size getter (main+0xa45920: logical divisions at main+0xa45978/+0xa459a8, fitted size returned packed), the resize handler (main+0xa43ab0: the same divisions at main+0xa43b28/+0xa43b58, the logical-rect divisions at main+0xa43ba0/+0xa43bdc, offsets and the publish of the sizes), and the guest-Vulkan present\'s aspect-fit (vka_guest.c). On-device check pending'},
]
