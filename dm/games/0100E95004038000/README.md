# Xenoblade Chronicles 2

Base title ID `0100E95004038000`, update 3.0.1 (`v1114112`), SDK 3.5.0,
Monolith's engine, NVN. Modules: `main`, `subsdk0` (NintendoSDK_movie), `sdk`.
The build IDs are in [game.tsv](game.tsv).

## Current status

Registered from the 3.0.1 update alone (a merged `.nup` holding the base and
3.0.1 as one package). It has not been run on a host or a device yet: the
profile's tables are the 3.0.1 split, and its memory values are the ones the
earlier 2.1.0 bring-up measured (see git history for that note).

The shader tables come from the game's own RomFS and `main` of this 3.0.1
dump: 12,738 shaders (4,089 vertex, 8,633 pixel, 3 geometry, 13 compute),
9,512 variation pairs and 13 compute answer rows. The 2,834 shaders of the
add-on content are not in it: the dump has no usable DLC (only placeholders
and one small pack), so the tables cover the base game and 3.0.1 only.

## Profile and memory

The NPDM declares no system resource. Startup sets a `0xC9400000`-byte heap
inside the profile's 4 GB guest reservation. The application pool remains
`0xCD500000`, with 256 MB each for alias memory and stacks. `pad_layout full`
supplies both sticks and the D-pad.

## Files and shaders

The RomFS holds `bf2.arh` / `bf2.ard` and the streamed data. The existing
Monolith archive reader decodes its XBC1-compressed HCPS programs.

## Validation

Measured on Snapdragon 870 / Adreno 650 / 8 GB / Android 14 with Turnip
v27.0.0-R3 (`a0b2a995`):

- **Baseline** (f601–f900): 23.5–25.5 fps (dips to 15.7), frame p50/p95
  38.08/54.24 ms, 115/300 dropped frames, GPU p50 27.06 ms, 310–535 ms
  whole-pool placement freezes, footprint 2356 MiB.
- **Test E1** (`DM_VK_AFF_MID_FIRST=1`, f601–f900): 27.6–28.3 fps, replay
  wait-for-core 3.0–6.2 ms (16–25 preempts), condvar bursts 92–138 ms.
- **Test E2** (`DM_VK_AFF_MID_FIRST=0`, f601–f1200): 29.3–30.0 fps, frame
  p50/p95 33.26/36.92 ms (f601–f900) and 33.29/39.73 ms (f901–f1200),
  38–43/300 dropped frames, GPU p50 23.00–24.62 ms, replay wait-for-core
  0.1 ms (1–2 preempts), 0 placement freezes, 0 segment joins, footprint
  1760–1861 MiB. Visually clean with `DM_VK_POOL_FB=1`, `DM_VK_SAFE_FDIV=1`,
  `DM_VK_SAFE_RSQT=1`, and `DM_VK_UBWC=2` kept at their safe defaults.

- **Batch 1 Run 1** (`d8fc5c6f`, `game.tsv` defaults with `DM_VK_RP_BAR_NARROW=1`,
  f901–f1200): 28.4–29.2 fps, GPU p50/p95 23.95/28.58 ms, 350 RP,
  95 full / 283 narrow RP barriers, `other 82.8` (`bar_nokeep 67.5`,
  `prep_clear 12.5`, `chunk_part 1.9`, `sub_end 1.0`), `bar_other 94.9`
  (`wr 60.3`, `inpass 34.6`), `vka_tex_prepare` `full scans = 0.0/frame`.
- **Batch 1 Run 2** (`d8fc5c6f`, `DM_VK_RP_BAR_NARROW=2`): visually clean;
  full `ALL_COMMANDS` barriers dropped 69.5% (`95 -> 29/frame`, 350 narrow RP),
  GPU p95 improved (`28.58 -> 27.46 ms`), frame max improved
  (`81.46 -> 51.43 ms` in f901–f1200), steady 28.5–29.3 fps.
- **Batch 2 Baseline** (`d41953be`, 2,822 frames): `sets` dropped
  `3.3–3.45 -> 2.71–3.08 us/draw`, `re-uploads` reached `13,656` at f2401
  (`15,765` at f2701), `unchanged_skip` `4,032` cumulative, `hot` `10` active
  (`6,509 KiB`), `8,735` VMA split pieces (`13,348/65,530`), `track`
  `2.77 -> 3.60 ms/frame` (f2101–f2401).
- **Batch 2 Test A** (`d41953be`, `DM_DIRTY_BLOCK_AT=0 DM_DIRTY_FAULT_RUN_KB=64`):
  visually clean; switched dirty tracking immediately to 64 KiB blocks, cut
  re-uploads ~44% (`13,656 -> 7,687` at f2401; `15,765 -> 10,233` at f2701),
  cut cumulative unchanged skips 98% (`4,032 -> 79`), dropped false hot
  promotions (`10 active / 6,509 KiB -> 0 active`), cut VMA split pieces ~40%
  (`8,735 -> 5,311`), and cut `track` (`2.77 -> 1.68 ms` at f2101;
  `3.60 -> 2.46 ms` at f2401).
- **Batch 2 Test B** (`d41953be`, Test A + `DM_VK_TEX_UNCHANGED_MAX_KB=1024`):
  proved at f3003 that 98% (`10.2/10.4` per frame, `2.98 MB/frame`) of
  remaining re-uploads are `<= 1 MiB` (below `upload_bands_tracked()`'s old
  1 MiB floor) and ~95% are genuine content updates (`unchanged_skip`
  `0.5/frame`). Raising `DM_VK_TEX_UNCHANGED_MAX_KB` to `1024` added
  +300–500 MiB RAM and hit a `201.2 ms` on-CPU spike at f3076, so the default
  `128 KiB` cap is kept.
- **Batch 3 Run 1** (`fe1db071`, `game.tsv` defaults, `DM_VK_TEX_LAZY_IDLE=0`):
  visually clean; `re-uploads` `9,708` at f2700, GPU max `40.9 ms`,
  `3` `slow tex-prepare` lines.
- **Batch 3 Run 2** (`fe1db071`, `DM_VK_TEX_LAZY_IDLE=1`): visually clean
  (also verified visually clean on South Park for 4,800 frames); re-uploads
  dropped **-92%** vs Run 1 (`9,708 -> 816` at f2700; **-95%** vs Batch 2),
  `track` stayed flat at `0.16–0.22 ms/frame` through f3001, GPU max dropped
  `40.9 -> 26.4–30.2 ms`, and `slow tex-prepare` dropped `3 -> 0`.
- **Batch 4** (`7eea5004`, `game.tsv` defaults with `DM_VK_TEX_LAZY_IDLE=1`):
  visually clean across 3,059 XC2 frames and South Park. Range-scoped
  `nvn_dirty_hold()` eliminated placement stalls on `vk-replay` (`f954`:
  `178.6 ms` placement → `new images 1.6 ms`, `0` hold wait); `tbdr_scan`
  dropped -35% to -45% (`0.70–0.87 ms/frame`); `track` stayed flat at
  `0.15–0.36 ms/frame`.
- **`DM_VK_CHUNK=250` A/B** (`7eea5004`, rejected): at identical `2054/2361 MHz`
  clocks, regressed XC2 (`27.7 -> 24.6 fps`, `+1.8 ms` replay CPU, `+2.0 ms`
  encoder CPU on mid cores, `6.0` vs `3.7` parts/frame), so default `500` stays.
- **Batch 5** (`428f7028`, `game.tsv` defaults with `DM_VK_TEX_LAZY_IDLE=1`):
  visually clean across 3,340 XC2 frames (and 3,767 South Park frames). Median
  frame time `33.27–33.55 ms` across `f1200–f3300`, `replay recording`
  `-2.8 to -3.4 ms/f`, `dropped frames` `-41% to -58%`, `rt_att 100%`, steady
  `28.7–29.9 fps` during gameplay.
- **`audren_noblock on` A/B** (`39ffc19d`, Turnip v27.0.0-R3, SD870):
  - **Root cause** (diagnosed via `DM_HITCH_DUMP=80:30`): 21/21 dumps showed
    audio thread `0x1029` (`main+0x89e640` / `AudioRenderSystem::Update`)
    inside `hle_audren.c`'s pacing `pthread_cond_timedwait` (`host-work`)
    holding guest mutex `0x506d81eb50` while `0x1001 'main thread'`
    (`main+0x89c8ec` / `main+0x56e990`) blocked on that mutex, stalling the
    presenter for `90–145 ms` per frame.
  - **Before** (`39ffc19d`, default): `14.5–16.6 fps` bursts in progression
    areas (`f900–f1200`: p50 `37.18–42.97 ms`, p95 `68.74–114.88 ms`,
    `106–158` dropped / 300 frames).
  - **After** (`39ffc19d` + `DM_AUDREN_NOBLOCK=1`): `29.1–29.5 fps` at
    `1,750–2,200` draws and `26.1–27.8 fps` at `2,492–2,984` draws
    (`f900–f1500`: p50 `33.27–33.63 ms`, p95 `42.48–47.56 ms`, `34–55`
    dropped / 300 frames); audio healthy (`3000/3000 not silent`, `17`
    catch-up renders over `15,000` audio frames / `82 s`, `0` underruns after
    startup). Enabled permanently via `audren_noblock on`
    ([audio.md](../../../docs/reference/audio.md#a-cutscene-presenter-blocked-in-the-catch-up-queue-wait));
    `DM_AUDREN_NOBLOCK=0` overrides it.

## Profile keys

| Key | Value | Reason |
|---|---|---|
| `low_ram_place_part_mb` | `256` | Places pools ≥256 MiB by 64 MiB default granule (16/32 MiB caused 29–117 ms segment joins; 64 MiB had 0 joins and 0 whole-pool freezes). |
| `audren_noblock` | `on` | Replaces `AudioRenderSystem::Update`'s pacing waits with a 5 ms rate limit on catch-up renders so audio thread `0x1029` does not stall `0x1001` via mutex `0x506d81eb50`. |
| `game_env` | `DM_VK_RP_BAR_NARROW=2 DM_VK_RT_WB=0 DM_VK_AFF_MID_FIRST=0 DM_DIRTY_BLOCK_AT=0 DM_DIRTY_FAULT_RUN_KB=64 DM_VK_TEX_LAZY_IDLE=1` | Matches the verified Batch 3 Run 2 configuration (`DM_VK_TEX_LAZY_IDLE` stays global default `0`). |

`DM_RENDER_SCALE` has no effect on XC2 because the profile has no
`patches.py` / `RENDER_SCALE` stub (`dm_fps_state_apply()` returns early when
`dm_fps_state` is null). `game.py header` and the repository's profile and
docs tests pass.
