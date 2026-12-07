# Unravel Two (`0100E5D00CC0C000`)

Base version 1.0.1 (`v65536`), Nintendo SDK 6.4.0, NVN and FMOD. Coldwood's PhyreEngine (`Phyre::PRendering` throughout `main`). The host loads `main`, `subsdk0` (NintendoSDK_movie 6.4.0) and `sdk`; `subsdk1` (GLSLC) is not loaded, as `main` imports nothing from it that the host does not supply.

Profile made from a survey of the user's own `.nup`, read in place (no unpacking/extraction); **bring-up is still open** — no Mac, iPhone or Android run has been made. This is a provisional profile: it has no shader tables yet (see [Files and shaders](#files-and-shaders)), so it carries no `readiness.tsv` status row and is not in the APK's `nxGames` list.

## Identity

- Title ID / program ID `0100E5D00CC0C000` (NACP and NPDM `ACI0`, 64-bit), one `base` package, no updates or add-ons. Console meta version `1.0.1`.
- `build v65536 1.0.1` keyed by NSO build ID: `main=f04d4fe8bf580369c4a44a810645ece7`, `subsdk0=b2bfdeddd143de2d821031fe668d097b`, `sdk=e29be8ad6778527aa248310d0c71a8a5`.
- `main` 7,123,352 bytes stored (13,700,900 bytes loaded, but 0xabb90dc — 171 MiB — of bss); `subsdk0` 3,564,776 bytes, `sdk` 5,231,344 bytes, `subsdk1` (GLSLC) 4,151,613 bytes, `rtld` 7,391 bytes. `nvnBootstrapLoader` in `main` and `sdk` (NVN); FMOD strings in `main`.

## Memory

- NPDM declares **0 MB of system resource** (`sys_resource 0x0`, `IsVirtualAddressMemoryEnabled` false).
- `main` sets its own heap of at most pool − 64 MB − 171 MB of bss (its bss counted as used memory).
- Initial keys from `dm/games/profile_guess.py`'s rules (provisional, refine on a real boot; no `mem_used` row yet — it comes from the rewritten modules at bring-up): `mem_reserve 0xf0000000` (a 3072 MB heap region), `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x0`.

## Files and shaders

- RomFS: 22 files, 2,923,050,831 bytes.
  - `NVNKits/Data.kit` (1,509,189 bytes, `kit!` index) and `Data.kit.0` … `Data.kit.11` (12 parts, 2,364 MB in all): the PhyreEngine kit the game streams everything from. Parts hold whole entries; the first entry of `.1` … `.11` begins with a 6-byte header then an `RYHP` effect, and `.0` begins with a JSON-looking entry (`"variables"`) before its first effect at +137,405,320.
  - `NVN/Sounds/Switch/`: FMOD banks (`Master Bank.bank` 164 MB, `Music Bank.bank` 350 MB, `Master Bank.strings.bank`), and `NVN/Sounds/Pike/Pike.fspro.NVN.phyre` (2,607 bytes, `RYHPP`).
  - `NVN/V/*.mp4` (4 trailers) and `NVN/Video/video_info.txt`.
- `romfs_marker NVNKits/Data.kit`.
- **No shader tables yet.** A full `shader_split.py` scan of this RomFS and `main`, read in place, finds **0 shaders**: the effects in the kit parts are `RYHP` records with an `!NVN` chunk (148 `RYHP` in the first 8 MB of `Data.kit.1`), but no Maxwell GFX code header, NVN control-section magic or GLSL `#version` occurs in that range — the programs are not in the NVN control/code form `phyre_shaders` reads from FFX's `.vbf` entries, and there is no kit reader. `subsdk1` is GLSLC, but `main` imports no `glslcCompile` symbol, so a run-time compile path from the effect data is unconfirmed. The open work is a `Data.kit`/`!NVN` reader for the split (the `kit!` index in `Data.kit` names the entries the parts hold); tables, readiness rows and the `nxGames` listing follow from it.

## Open

- A `Data.kit` reader in `shader_split.py` (index + `!NVN` chunk layout), then the shader tables, `readiness.tsv` and the Android pack/library.
- Bring-up: no boot run (Mac first, then Android on system driver and Turnip). Memory keys above are `profile_guess`'s, unmeasured; `mem_used` follows from the rewritten modules.
- iPhone: untested; no IPA has been built.

## Found on this game

No recorded findings yet.
