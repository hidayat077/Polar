# Ys X: Nordics (0100BAC01E57E000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
CUTS = {
  # Ys X: Nordics 1.0.3 (v196608) main: 60 fps (30 on the Switch). Falcom's frame config is set by boilerplate blocks in the
  # engine/scene init functions: mov w9, #30 stored to [config+0x34] (the minimum-delta / dynamic-resolution target;
  # config is the object at [main+0xb402e0]) and mov w1, #30 handed to the presenter object's +0xd8 virtual call, which
  # derives the present interval from it. Four such blocks exist in this build: engine init (main+0x2223b0, block at
  # +0x2227d0), the Falcom-logo scene (main+0x22a4e0, +0x22a88c), the menu/gameplay setup (main+0x22b320, +0x22b6a8) and the
  # per-scene applier (main+0x22ba30, +0x22bc74; it skips its block for the title and logo scenes by name). Each becomes 60:
  # the w9 store is the speedup fix (at 60 presents a 1/30 minimum delta would step the game twice as fast), the w1
  # argument asks the presenter for interval 1. The logo block's w9 store stays 30, as in StevensND's 60 fps mod for this
  # build (switch-port-mods, Ys X Nordics US 1.0.3), whose three sites -- logo w1, and the menu block's w9+w1 -- these cuts
  # extend to the two remaining identical blocks; the logo screen itself still runs at its own 15 (the +0x30 field every
  # block sets right after, untouched). FPSLocker Warehouse's config for this build instead writes the fps target into
  # [main+0xc50788]+0x34 at every present; its dynamic-resolution, gameplay-speed and UI-speed issues are marked solved
  # there. The profile's present_interval display and fps_limit 60 (game.tsv) keep the host presenting every display tick.
  'c55f6b8aefa54324c8e3debe0912c57c': [
    (0x2227d0, 'c9038052', '89078052', 'engine init frame config: mov w9, #30 → mov w9, #60 (stored to config+0x34, the minimum-delta/dynamic-resolution target)'),
    (0x2227d8, 'c1038052', '81078052', 'engine init presenter: mov w1, #30 → mov w1, #60 (argued to the presenter +0xd8 call)'),
    (0x22a88c, 'c1038052', '81078052', 'Falcom logo presenter: mov w1, #30 → mov w1, #60 (argued to the presenter +0xd8 call; its w9 store stays as in StevensND\'s mod)'),
    (0x22b6a8, 'c9038052', '89078052', 'menu/gameplay frame config: mov w9, #30 → mov w9, #60 (stored to config+0x34; the speedup fix)'),
    (0x22b6ac, 'c1038052', '81078052', 'menu/gameplay presenter: mov w1, #30 → mov w1, #60 (argued to the presenter +0xd8 call)'),
    (0x22bc74, 'c9038052', '89078052', 'per-scene frame config: mov w9, #30 → mov w9, #60 (stored to config+0x34; the applier skips this block for title/logo scenes)'),
    (0x22bc7c, 'c1038052', '81078052', 'per-scene presenter: mov w1, #30 → mov w1, #60 (argued to the presenter +0xd8 call)'),
  ],
}

# Ys X: Nordics 1.0.3 main: the perspective cameras follow a picture wider than 16:9 (Game settings >
# Aspect ratio / Screen shape; dm/host/android/ysx_wide.c, GPL-3.0-or-later). One observation gate (kind 0,
# the register holding the aspect in bits 0-4): Falcom's camera update (main+0x8ff49c) switches on the
# camera's mode (+0x84); its perspective arm (mode 1) computes aspect = (float)width / (float)height from
# the camera fields at +0xa8/+0xac (filled by the camera loader at main+0x8ffdb0 from the scene's
# width/height/cam_fov/cam_dist keys; fdiv at main+0x8ff698), stores it to the stack parameter block at
# main+0x8ff6bc (fov at +0x350, aspect at +0x354, near 0.1 / far 1000.0 at +0x358), scales the frustum
# corners with it (main+0x8ff738) and stores the matrix to the camera at +0x0. The gate sits on that store
# and widens s8 before it executes, only when DM_VK_PICTURE_ASPECT is wider than 16:9 and the aspect is
# the frame's. The orthographic arm (mode 0), the child-copy arm (mode 2) and the presenter's window/crop
# fitting (window builder sizes at main+0x8a44e4, the crop compare at main+0x434624) are not gated, so the
# frame stays 16:9 and only the perspective projections widen (Hor+). The original word is position
# independent and checked by the rewriter.
_YSX_WIDE = 42   # OBS_YSX_WIDE in dm/host/dm.h
OBS = {
  'c55f6b8aefa54324c8e3debe0912c57c': [
    (0x8ff6bc, _YSX_WIDE | 8 << 8, 'bd0357e8', 'perspective camera aspect store (str s8,[sp,#0x354], aspect = width/height from fdiv at +0x8ff698); s8 widened before the store'),
  ],
}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md): what, its binding now, the loosest it could have (goal),
# purpose, why; blocked or kept: why the gap stays open (cannot close yet, or left open on purpose); checked: what was checked on game files (else a judgement)
BINDING = [
    {'what': 'frame config and presenter target 30 → 60 at the four Falcom frame-config blocks (+0x2227d0/+0x2227d8, +0x22a88c, +0x22b6a8/+0x22b6ac, +0x22bc74/+0x22bc7c)',
     'now': 'build', 'goal': 'game', 'purpose': 'frame rate',
     'why': "the game's own boilerplate frame-config blocks in its engine-init, logo, menu/gameplay and per-scene setup functions: each stores 30 to the frame config's +0x34 field (minimum delta and dynamic-resolution target) and passes 30 to the presenter; 60 fps is the profile's present_interval display + fps_limit 60 in game.tsv",
     'checked': 'disassembled all four blocks in 1.0.3 main c55f6b8aefa54324 (store to [[main+0xb402e0]+0x34] and presenter +0xd8 call in each; the per-scene block skips title/logo scenes by name); the menu block and logo arg are the sites of StevensND\'s hardware-tested 60 fps mod for this build, and FPSLocker Warehouse marks this build\'s dynamic-resolution, gameplay-speed and UI-speed issues solved. On-device check pending'},
    {'what': 'camera aspect: the perspective cameras follow a picture wider than 16:9 (Game settings > Aspect ratio / Screen shape)',
     'now': 'build', 'goal': 'game', 'purpose': 'rendering',
     'why': 'Falcom\'s camera update (main+0x8ff49c) perspective arm (mode 1 at +0x84) is this build\'s code: aspect = (float)width / (float)height (fields +0xa8/+0xac, filled by the camera loader at main+0x8ffdb0 from the scene width/height/cam_fov/cam_dist keys) at main+0x8ff698, stored to the stack parameter block at main+0x8ff6bc and scaled into the frustum corners at main+0x8ff738, the matrix stored to the camera at +0x0. The orthographic arm (mode 0), the child-copy arm (mode 2) and the presenter\'s window/crop fitting stay ungated, so the frame remains 16:9 and only the perspective projections widen (Hor+, the vertical field kept)',
     'blocked': 'one build on hand; the aspect store could be found by function fingerprint (the width/height fdiv feeding the parameter block in the mode switch)',
     'checked': 'disassembled in 1.0.3 main c55f6b8aefa54324c8e3debe0912c57c, read in place from the user .nup: the camera loader (main+0x8ffdb0: mode/width/height/cam_fov/cam_dist keys to +0x84/+0xa8/+0xac/+0x88/+0x8c), the camera update (main+0x8ff49c: mode switch, perspective arm fdiv at +0x8ff698, aspect store at +0x8ff6bc, frustum scaling at +0x8ff738, matrix stores at +0x8ff7f0..; orthographic arm at +0x8ff54c, child-copy arm at +0x8ff5cc), the window builder sizes (main+0x8a44e4, from the display singleton at [main+0xb41190]+0xb0) and the presenter crop fit (main+0x434624 compare, main+0x8a4d24 nvnWindowSetCrop). On-device check pending'},
]
