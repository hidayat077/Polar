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

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md): what, its binding now, the loosest it could have (goal),
# purpose, why; blocked or kept: why the gap stays open (cannot close yet, or left open on purpose); checked: what was checked on game files (else a judgement)
BINDING = [
    {'what': 'frame config and presenter target 30 → 60 at the four Falcom frame-config blocks (+0x2227d0/+0x2227d8, +0x22a88c, +0x22b6a8/+0x22b6ac, +0x22bc74/+0x22bc7c)',
     'now': 'build', 'goal': 'game', 'purpose': 'frame rate',
     'why': "the game's own boilerplate frame-config blocks in its engine-init, logo, menu/gameplay and per-scene setup functions: each stores 30 to the frame config's +0x34 field (minimum delta and dynamic-resolution target) and passes 30 to the presenter; 60 fps is the profile's present_interval display + fps_limit 60 in game.tsv",
     'checked': 'disassembled all four blocks in 1.0.3 main c55f6b8aefa54324 (store to [[main+0xb402e0]+0x34] and presenter +0xd8 call in each; the per-scene block skips title/logo scenes by name); the menu block and logo arg are the sites of StevensND\'s hardware-tested 60 fps mod for this build, and FPSLocker Warehouse marks this build\'s dynamic-resolution, gameplay-speed and UI-speed issues solved. On-device check pending'},
]
