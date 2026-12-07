# Mewgenics (`04009B802881A000`)

Switch 2 base package `v0`, display version 1.1.21220, Nintendo SDK 21.4.4 built for the Switch 2 (`Ounce`), NVN2 (provisional, see [Open](#open)). Nicalis' engine is not named by its files; what they show is the asset tree: PSWF art and cutscene packs, `.gon` data, loose WAV/OGG audio, and GLSL sources (`shaders/*.shader`) shipped with NVN, SPIR-V and PSSL shader variants side by side.

Profile made from a survey of the user's own `.nup`, read in place through `dm/tools/nup.py` (TOC and file streams only; the `.nup` was not unpacked or extracted anywhere); **bring-up is still open** — the first Android boot (2026-12-07, Turnip) aborted in `nninitStartup` on its heap request, and the resized block below awaits its retest. No Mac or iPhone run has been made.

## Identity

- Title ID / program ID `04009B802881A000` (`main.npdm` `ACI0`, 64-bit), one `base` package at NCM version 0, no update or add-on packages in the `.nup`. The console meta block (NACP) names it `Mewgenics`, publisher `Nicalis`, display version `1.1.21220`; its language flag offers American English, Japanese, French, German, Spanish, Italian, Russian, Korean, Simplified Chinese and Brazilian Portuguese.
- `build v0 1.1.21220` keyed by NSO build ID: `main=2b5b50dd34e74ff21c7488a7507523bd`, `sdk=41d4de4a3b78214ad20c896960df0e5e`.
- `main` 9,644,250 bytes stored (20,553,048 bytes loaded: segments 14,515,184 / 3,512,112 / 2,525,752 bytes, bss 808,392 bytes); `sdk` 7,767,216 bytes stored (15,301,324 bytes loaded, bss 1,864,800 bytes); `rtld` is not loaded, as usual.
- The host loads `main` and `sdk`. `subsdk0` (NintendoSDK_Vulkan 21.4.4, 52,262,945 bytes stored) and `subsdk1` (NintendoSDK_OpenGL 21.4.4, 25,286,550 bytes stored) are NVIDIA's GPU drivers and are not loaded (the `dm/games/profile_guess.py` rule: they program the GPU through NvRm, which the host does not have). `subsdk2` (NintendoSDK_movie 21.4.4, 531,967 bytes stored) is not loaded either: `main` imports nothing from it. Confirm the drops at the first boot.

## Memory

- The NPDM declares 64 MB of system resource (`sys_resource 0x4000000`, virtual address memory on), and `main` imports `nn::os::SetMemoryHeapSize` (and `nn::mem::StandardAllocator`).
- Initial keys from `dm/games/profile_guess.py`'s rules for that combination: `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000` (the Switch 2's 9 GB pool, `spec: Ounce` in `sdk`), and a 5 GB block whose 128 MB heap remainder the heap check is meant to resize. That first Android boot (2026-12-07, Turnip) stopped exactly there: `SetHeapSize OOM: req 0xdc400000 > cap 0x8000000`, then an `nn::diag` abort (Result `0x1003`) at `main+0x1dee54` in `nninitStartup`, before `nnMain`. Sized from that measured request by `profile_guess.heap_signals`' rule — the heap region rounded up to 0xe0000000 (3.5 GB), the block grown beside the alias region instead of shrinking it to the 1 GB minimum — `mem_reserve` is now `0x218000000` (256 MB front + 4.375 GB alias + 256 MB stack + 3.5 GB heap). Alias reach is still unmeasured (no `DM_REGIONS` run yet), so the split stays provisional.

## Files and shaders

- RomFS: 20,758 files, 5,491,113,561 bytes.
  - `audio/`: 17,171 files — 16,076 WAV (voices, combat and UI effects) and 835 OGG (music and ambience).
  - `pswfs/`: 117 `.pswf` packs, 1,919,665,340 bytes (art sets and the cutscenes under `pswfs/cutscenes/`); the biggest, `pswfs/events.pswf` (168,234,274 bytes), is the `romfs_marker`.
  - `levels/`: 2,361 `.lvl` files; `data/`: 228 `.gon`/text files (abilities, characters, items, text); `textures/`: 54 PNGs.
  - `sce_sys/` and `sce_module/` carry the PlayStation 4 side of the same asset tree (`param.json`, `libSceNpCppWebApi.prx`, `libc.prx`); nothing loads them on Switch.
- `zip_store .ogg:.png:.prx:.pswf:.ucp:.metallib` (the `build_ipa_from_nsp.py` store rule from the survey's extensions and header magics, plus `.metallib`).
- **Shaders:** `shaders/` holds 813 files: 51 GLSL 1.50 sources (`*.shader`, including the shared `swf_lib.shader`) and, per shader, three compiled variants — `shaders/nvn/*.shader.vs` / `.fs` (BNSH; each `.vs`/`.fs` pair has the same size, the same variation shipped under both stage names), `shaders/spirv/*.shader.vert` / `.frag` (SPIR-V) and `shaders/pssl/*.shader.vs` / `.fs` (PS4 ELF), each with a `.desc` beside it. `shader_groups /shaders/nvn/=nvn` names the NVN set. `shader_split.py` read the `.nup` in place (no extraction) and found **70 shaders** in [`shader_map.tsv`](shader_map.tsv): 42 pixel and 28 vertex (distinct keys — the pairs share vertex keys), all first seen in `shaders/nvn/*.shader.fs` BNSH var0; 42 variation pairs in [`shader_pairs.tsv`](shader_pairs.tsv); [`shader_facts.tsv`](shader_facts.tsv) has no rows (no compute shaders) and [`pso_pairs.tsv`](pso_pairs.tsv) is empty. **Open:** which variant the Switch 2 build loads at run time is unconfirmed — `main` imports `nvnBootstrapLoader` (defined by `sdk`), only `vkGetInstanceProcAddr` of Vulkan and the EGL entry points of the unloaded OpenGL driver, and it weakly imports `glslcCompile`, which no ExeFS module defines (the Captain Toad pattern). `profile_guess.shader_sources` classifies the graphics as NVN from the loader import; the `nvn/` BNSH set above is the assumed source until a boot confirms it.

## What it needs

| Setting | Where | Why |
|---|---|---|
| 8.375 GB guest layout with the 9 GB Ounce pool: `mem_reserve 0x218000000` (a 3.5 GB heap region beside the 4.375 GB alias region), `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000`, `sys_resource 0x4000000` | [`game.tsv`](game.tsv) | profile_guess's rules for a virtual-address-memory game that sets a heap on an Ounce `sdk`, with the block grown from the measured 3524 MB heap request of the first Android boot; provisional until a `DM_REGIONS` run measures the alias reach |

Not set yet (bring-up's to find): `pad_layout` (a 2D tactics game played with a cursor; the files alone do not decide the layout), `depth_mode`, and the frame-rate keys.

## Open

- Bring-up: the first Android boot (2026-12-07, Turnip) reached `nninitStartup` and aborted on the heap request (see [Memory](#memory)); with the block grown it needs a retest, then the Mac loop and a phone run on the system driver and Turnip. The alias reach (a `DM_REGIONS` run) and the dropped `subsdk0`/`subsdk1`/`subsdk2` are still unmeasured.
- The run-time graphics backend and shader folder (`nvn/` assumed, see [Files and shaders](#files-and-shaders)) are unconfirmed until a boot.
- No Android shader library has been built, so `readiness.tsv` carries only the `status` row; add its feature/memory rows from a measured Prepare (`dm/tools/library_caps.py`).
- `pso_manifest.tsv` (the prewarm seed list) is empty until recorded from runs.
- iPhone: untested; no IPA has been built.

## Found on this game

- **Resolved (pending retest): `SetHeapSize OOM: req 0xdc400000 > cap 0x8000000`, then an `nn::diag` abort (Result `0x1003`) at `main+0x1dee54` in `nninitStartup` ([The provisional virtual-address layout leaves a 128 MB heap](../../../docs/reference/memory.md#the-provisional-virtual-address-layout-leaves-a-128-mb-heap)):** the guess's VA+heap layout left only the 128 MB remainder of the 5 GB block for the heap, and the game asks for 3524 MB. `mem_reserve` is grown to `0x218000000` so the heap region is 3.5 GB beside the unchanged 4.375 GB alias region; the retest on Android (Turnip and the system driver) is still open.
