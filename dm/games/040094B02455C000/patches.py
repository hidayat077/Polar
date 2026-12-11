# MOUSE P.I. For Hire (040094B02455C000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
_MOUSE_WIDE = 46       # OBS_MOUSE_WIDE in dm/host/dm.h

# MOUSE P.I. For Hire 1.2.2 main: the camera follows a picture wider than 16:9 (Game settings >
# Aspect ratio / Screen shape; dm/host/android/mouse_wide.c, GPL-3.0-or-later). One observation gate
# (kind 0, the dividend register in bits 0-4): the per-camera projection builder (main+0x1a62c00,
# called per camera from main+0x1a182d8 with the camera's aspect float (field +0x3c, via the getter at
# main+0x1a3a630), a second float (field +0x48) and its screen size pair) fills a projection-parameter
# struct; its perspective arm takes tan(fov * pi/360) of the view info's fov field (+0x10), forms
# 2*aspect in s1 (fadd at main+0x1a62c9c) and divides it by the info field at +0x1c4 at main+0x1a62ca8
# (`fdiv s1,s1,s10`), then divides the reciprocal tan by the result into output+0x5c (main+0x1a62cb4) --
# the horizontal scale, proportional to 1/(aspect*tan). The gate sits on that fdiv and scales the
# dividend so the aspect becomes the picture's when it is the frame's (16:9 or its 1.6 neighbour, in
# proportion; the reciprocal reading is handled the other way), only when DM_VK_PICTURE_ASPECT is wider
# than 16:9; fov and every other derived value keep their shipped form (Hor+). The ortho arm (the
# branch storing the aspect float straight to output+0x5c) has no division to gate and is left alone.
# The original word is position independent and checked by the rewriter.
OBS = {
    'bf453c0d862d3629012d027e04c0957c': [
        (0x1a62ca8, _MOUSE_WIDE | 1 << 8, '1e2a1821', 'camera aspect division (fdiv s1,s1,s10, twice the camera aspect over the info field; perspective arm of the projection builder); dividend s1 scaled so the aspect becomes the picture shape'),
    ],
}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md): what, its binding now, the loosest it could have (goal),
# purpose, why; blocked or kept: why the gap stays open (cannot close yet, or left open on purpose); checked: what was checked on game files (else a judgement)
BINDING = [
    {'what': 'camera aspect: the view follows a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape)',
     'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'Unity\'s per-camera projection builder (main+0x1a62c00, called per camera from main+0x1a182d8) computes tan(fov*pi/360) and divides the reciprocal tan by the camera aspect (twice the aspect formed in s1, divided by the info field at +0x1c4 at main+0x1a62ca8) into the horizontal scale at output+0x5c; the gate scales that dividend on a frame aspect, so fov and the other derived values keep their shipped form (Hor+, the vertical field kept)',
     'blocked': 'one build on hand; the division could be found by function fingerprint (the pi/360 tan arm whose result is divided by twice the passed aspect)',
     'checked': 'disassembled in 1.2.2 main bf453c0d862d3629012d027e04c0957c, read in place from the user .nup: the projection builder (main+0x1a62c00: fov field +0x10, pi/360 and tanf at main+0x1a62c94, twice-aspect formation at main+0x1a62c9c, aspect division at main+0x1a62ca8, reciprocal-tan division at main+0x1a62cb4) and its per-camera caller loop (main+0x1a182d8, aspect float from the field getter at main+0x1a3a630, screen size pair from the camera fields at +0x40); the tanf call sites surveyed for other projection builders (frustum-plane and quaternion helpers) with no other aspect-fed tan division found. On-device check pending (the callback logs on its first execution, so the check also confirms this site is the gameplay path)'},
]
