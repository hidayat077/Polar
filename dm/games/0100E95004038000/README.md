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

Not yet run on this build. `game.py header` and the repository's profile and
docs tests pass; the shader library build for the Android pack is the first
check.
