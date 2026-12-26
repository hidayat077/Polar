#!/usr/bin/env python3
"""Unreal console variables in main found by their registered names, without a build ID: patch_nso.py writes each one's TAutoConsoleVariable offset into main's fixups (UE_CVAR:<name>),
and the host writes the variables the profile decides on (hle_fpslock.c: the frame limit and the present interval, fps_target and ue_fps_cvar; hle_uecvar.c: the texture streaming pool,
ue_texture_pool).
A TAutoConsoleVariable is a global in main's data: its static constructor loads the name (adrp + add), registers it through IConsoleManager (a blr), takes the object's address (adrp + add)
and stores the variable's value pointer at +0x10 (str x0, [xN, #0x10]); the value holds the game thread's copy, then the render thread's. The same sequence registers every variable in the
Unreal games here: Yoshi's Crafted World (UE 4.1x, UTF-32 names), Pikmin 4 (4.26), OCTOPATH TRAVELER II and DRAGON QUEST VII Reimagined (4.27, UTF-16), OCTOPATH TRAVELER 0 (UE 5, a
base constructor called between the address and the store) and FINAL FANTASY RESONANCE (5.6); OCTOPATH TRAVELER (4.18) inlines it, addressing the objects from a page base made far
before the name (registered_at, base_of). A name registered at two objects gives none, with a [RED] reason.
Usage on its own: ue_cvar.py <module>... (the objects of NAMES in each)"""
import re, struct, sys, os

# The variables the host may write: the engine's frame limit, its present interval (rhi., or nvn. in the Switch RHI of UE 4.18), the texture streaming pool, a game's own frame-limit
# variable a profile names with ue_fps_cvar (SHIN MEGAMI TENSEI V: Vengeance's Project.FrameRateLimit, which its settings apply to t.MaxFPS), and universal UE4/UE5 renderer CVars
# driven by DM_UE_PERF / DM_UE_CVARS (hle_uecvar.c). A name a profile or host names must be listed here
NAMES = (
    't.MaxFPS', 'rhi.SyncInterval', 'nvn.SyncInterval', 'r.Streaming.PoolSize', 'Project.FrameRateLimit',
    'r.ScreenPercentage', 'r.DynamicRes.OperationMode', 'r.DynamicRes.MinScreenPercentage', 'r.DynamicRes.MaxScreenPercentage',
    'r.ShadowQuality', 'r.Shadow.MaxResolution', 'r.Shadow.CSM.MaxCascades', 'r.Shadow.DistanceScale',
    'r.AmbientOcclusionLevels', 'r.BloomQuality', 'r.DepthOfFieldQuality', 'r.MotionBlurQuality',
    'r.AntiAliasingMethod', 'r.Fog',
    'r.ViewDistanceScale', 'foliage.LODDistanceScale', 'r.StaticMeshLODDistanceScale',
    # the DM_UE_PERF=3 extreme preset (hle_uecvar.c): the renderer variables a PC
    # "potato" Engine.ini turns down, verified registered in Persona 3 Reload's
    # Switch 2 main (the first game checked for this set); a game without one
    # simply gets no fixup for it
    'r.SecondaryScreenPercentage.GameViewport', 'r.Upscale.Quality',
    'r.PostProcessAAQuality', 'r.LensFlareQuality', 'r.FastBlurThreshold',
    'r.EyeAdaptationQuality', 'r.SceneColorFringeQuality',
    'r.Tonemapper.Quality', 'r.TonemapperGamma', 'r.Tonemapper.GrainQuantization',
    'r.AmbientOcclusionRadiusScale', 'r.SSR.Quality',
    'r.SSS.Scale', 'r.SSS.SampleSet', 'r.SSS.Filter',
    'r.SeparateTranslucency', 'r.RefractionQuality', 'r.ReflectionEnvironment',
    'r.DoTiledReflections', 'r.Water.SingleLayer.Reflection',
    'r.LightFunctionQuality', 'r.ParticleLightQuality', 'r.EmitterSpawnRateScale',
    'r.DetailMode', 'r.MaxAnisotropy', 'r.MipMapLODBias',
    'r.Streaming.MipBias', 'r.Streaming.Boost',
    'r.Shadow.MaxCSMResolution', 'r.Shadow.CSM.TransitionScale', 'r.Shadow.FadeExponent',
    'r.Shadow.PreshadowExpand', 'r.Shadow.Preshadows',
    'r.Shadow.SpotLightTransitionScale', 'r.Shadow.SpotLightDepthBias',
    'r.Shadow.TexelsPerPixel', 'r.Shadow.PerObject', 'r.Shadow.PerObjectCastDistanceRadiusScale',
    'r.ParallelShadows', 'r.ContactShadows',
    'r.CompileShadersForDevelopment', 'r.UniformBufferPooling',
    'r.RayTracing', 'r.AllowStaticLighting',
    'fx.Niagara.QualityLevel', 'fx.NiagaraGlobalSpawnCountScale',
    'fx.MaxNiagaraGPUParticlesSpawnPerFrame', 'fx.NiagaraAllowGPUParticles',
    'fx.NiagaraAllowComputeShaders',
)
RET = 0xD65F03C0

def adrp_page(w, pc):
    imm = ((((w >> 5) & 0x7FFFF) << 2) | ((w >> 29) & 3)) << 12
    if imm & (1 << 32): imm -= 1 << 33
    return (pc & ~0xFFF) + imm
def is_adrp(w): return (w & 0x9F000000) == 0x90000000
def add_imm(w):   # add Xd, Xn, #imm (64-bit, optionally shifted by 12): (d, n, imm), or None
    if (w & 0xFF800000) != 0x91000000: return None
    return w & 31, (w >> 5) & 31, ((w >> 10) & 0xFFF) << (12 * ((w >> 22) & 1))

def writes(u, r):
    """Whether the instruction u may write general register r (r < 31). Errs towards yes: a write it cannot rule out stops base_of's search, which then finds nothing"""
    d, n, t2 = u & 31, (u >> 5) & 31, (u >> 10) & 31
    if (u & 0x7C000000) == 0x14000000: return (u >> 31) and r == 30                                   # b, bl: bl writes x30 (base_of stops at the calls it does not cross)
    if (u & 0x1C000000) == 0x10000000: return d == r                                                  # data processing, immediate
    if (u & 0x0E000000) == 0x0A000000: return d == r                                                  # data processing, register
    if (u & 0x0A000000) == 0x08000000:                                                                # loads and stores
        if (u & 0x3F000000) == 0x08000000: return r in (d, t2, (u >> 16) & 31)                        # exclusives: the loaded registers, a store's status
        if (u & 0x3A000000) == 0x28000000:                                                            # pairs: loads write both, pre- and post-index the base
            return bool((u >> 22) & 1 and not (u >> 26) & 1 and r in (d, t2)) or ((u >> 23) & 3 in (1, 3) and r == n)
        if (u & 0x3B000000) == 0x18000000: return d == r                                              # load literal
        if (u & 0x3B000000) == 0x38000000:                                                            # single register
            if (u >> 21) & 1 and (u >> 10) & 3 == 0: return d == r                                    # atomics (ldadd, swp, ...)
            if not (u >> 21) & 1 and (u >> 10) & 1 and r == n: return True                            # pre- and post-index
            return ((u >> 22) & 3) != 0 and d == r and not (u >> 26) & 1                              # a load into a general register
        if (u & 0x3B000000) == 0x39000000: return ((u >> 22) & 3) != 0 and d == r and not (u >> 26) & 1   # unsigned offset
        return False
    if (u & 0x0E000000) == 0x0E000000: return (u & 0x5F20FC00) == 0x1E200000 and d == r               # FP / SIMD: only the moves and conversions to a general register
    if (u & 0xFFF00000) == 0xD5300000: return d == r                                                  # mrs
    return False

def branch_target(u, s):
    """The target of the direct branch u at s (b, bl, b.cond, cbz / cbnz, tbz / tbnz), or None"""
    def sx(v, bits): return v - (1 << bits) if v >> (bits - 1) else v
    if (u & 0x7C000000) == 0x14000000: return s + 4 * sx(u & 0x3FFFFFF, 26)
    if (u & 0xFF000010) == 0x54000000 or (u & 0x7E000000) == 0x34000000: return s + 4 * sx((u >> 5) & 0x7FFFF, 19)
    if (u & 0x7E000000) == 0x36000000: return s + 4 * sx((u >> 5) & 0x3FFF, 14)
    return None

def base_of(word, text_end, r, t):
    """The address in xr at byte offset t when the code before t made it by adrp xr (+ add xr, xr) with no other write to xr since, and every path to t passes there: UE 4.18's inlined
    static constructors take a page base once and address many variables from it, with if / else blocks between (a forward b over the else block). The search back crosses a forward b
    that lands at or before t, and stops (None) at a ret, a br, any other b, a call that may overwrite xr (x0-x18), any other write to xr or 4,096 instructions. Then no direct branch
    from outside [adrp, t) within 1 MB (a conditional branch's reach) may land in (adrp, t], or there is a path to t that skips the adrp"""
    lo = None
    for s in range(t - 4, max(-4, t - 4 * 4096), -4):
        u = word(s)
        if u == RET or (u & 0xFFFFFC1F) == 0xD61F0000: return None                                        # ret, br
        if (u & 0xFC000000) == 0x14000000:                                                           # b, but not over an else block
            target = branch_target(u, s)
            if target is None or not s < target <= t: return None
        if r < 19 and ((u & 0xFC000000) == 0x94000000 or (u & 0xFFFFFC1F) == 0xD63F0000): return None    # bl, blr: x0-x18 may change
        if not writes(u, r): continue
        if is_adrp(u) and u & 31 == r: break
        if lo is None and (a := add_imm(u)) and a[0] == a[1] == r: lo = a[2]; continue
        return None
    else: return None
    for b in range(max(0, s - 0x100000), min(text_end, t + 0x100000), 4):
        if not s <= b < t and (x := branch_target(word(b), b)) is not None and s < x <= t: return None
    return adrp_page(u, s) + (lo or 0)

def _is_cvar_ctor(word, text_end, fn):
    """True when fn is an out-of-line TAutoConsoleVariable<T> constructor (UE 5.5/5.6: this=x0, flags=w1, name=x2, &default=x3, help=x4):
    saves x0 into a callee-saved register xR, makes two blr calls (RegisterConsoleVariable and AsVariable*), and stores x0 into [xR, #0x10]."""
    if fn is None or not (0 <= fn < text_end and fn % 4 == 0): return False
    saved, blrs = set(), 0
    for p in range(fn, min(text_end, fn + 0x100), 4):
        u = word(p)
        if u == RET: break
        if (u & 0xFFE0FFE0) == 0xAA0003E0:   # mov xD, xS
            d, s = u & 31, (u >> 16) & 31
            if s == 0 and 19 <= d <= 28 and blrs == 0: saved.add(d)
        elif (u & 0xFFFFFC1F) == 0xD63F0000:   # blr
            blrs += 1
        elif blrs >= 2 and (u & 0xFFFFFC1F) == 0xF9000800 and ((u >> 5) & 31) in saved:   # str x0, [xR, #0x10]
            return True
    return False

def registered_at(word, text_end, j, data_off=0):
    """The object registered under the name whose reference ends at byte offset j (add x1 or x2, the name, of the registration's call), or None. Returns (offset, is_ref): is_ref=False for
    TAutoConsoleVariable (str x0, [xN, #0x10] after blr, or UE 4.18 / UE 5.5-5.6 bl constructor / inlined constructor), is_ref=True for FAutoConsoleVariableRef (blr with x2 = &global_var >= data_off
    and no str x0, [xN, #0x10]). Anything else (a lookup by name, a log line) is no registration"""
    if not (name_add := add_imm(word(j))) or name_add[0] not in (1, 2): return None
    name_reg = name_add[0]
    val, name, registered, ref_addr = {}, False, False, None   # val: register → address made by adrp + add (or copied by mov); name: x1/x2 holds the name; ref_addr: x2 at registration (FAutoConsoleVariableRef)
    stored, after = set(), 0                   # stored: (xN, offset) of the 64-bit stores since the registration; after: the calls since it
    for t in range(max(0, j - 64), min(text_end, j + 192), 4):
        u = word(t)
        call = (u & 0xFC000000) == 0x94000000 or (u & 0xFFFFFC1F) == 0xD63F0000                       # bl, blr
        if t < j and (call or (u & 0xFC000000) == 0x14000000 or u == RET): val.clear(); continue      # before the name: another sequence
        if call:
            if not registered:
                if not name: return None
                if u >> 26 == 0x25:                                                                    # the variable's constructor
                    if name_reg == 2 and not _is_cvar_ctor(word, text_end, branch_target(u, t)): return None
                    return (val[0], False) if 0 in val else None
                if name_reg != 1: return None
                ref_addr = val.get(2)
                registered = True
            else: after += 1
            for r in range(19): val.pop(r, None)                                                       # what the call may overwrite
            stored = {(n, k) for n, k in stored if n >= 19}
            name = False; continue
        if (u & 0xFC000000) == 0x14000000 or u == RET: break                                          # b, ret: the constructor ended
        if registered and (u & 0xFFC00000) == 0xF9000000:                                              # str xT, [xN, #k]
            n, k = (u >> 5) & 31, ((u >> 10) & 0xFFF) * 8
            if u & 31 == 0 and k == 0x10 and n in val: return (val[n], False)                         # str x0, [xN, #0x10]
            if u & 31 == 0 and after and n not in val and (n, k - 0x10) in stored:                     # the inlined constructor
                b = base_of(word, text_end, n, t)
                return None if b is None else (b + k - 0x10, False)
            stored.add((n, k)); continue
        a, d, v = add_imm(u), u & 31, None   # d: the register the instruction writes, v: the address it then holds (None: unknown)
        if is_adrp(u):
            if registered and d == 1: break                                                            # the next variable's name
            v = adrp_page(u, t)
        elif a:
            if a[1] in val: v = val[a[1]] + a[2]
            elif not registered and a[0] == 0 and 19 <= a[1] <= 28:
                b = base_of(word, text_end, a[1], t)
                if b is not None: v = b + a[2]
        elif (u & 0xFFE0FFE0) == 0xAA0003E0: v = val.get((u >> 16) & 31)                               # mov xD, xS
        elif (u & 0x0A000000) == 0x08000000:                                                          # loads and stores
            if not (u >> 22) & 1: continue                                                             # a store writes no register
            if (u & 0x3A000000) == 0x28000000: val.pop((u >> 10) & 31, None)                          # ldp: its second register too
        elif (u & 0x1C000000) == 0x14000000: continue                                                 # branches, system instructions
        if d == name_reg: name = t == j
        if v is None: val.pop(d, None)
        else: val[d] = v
    if registered and data_off and ref_addr is not None and ref_addr >= data_off:
        return (ref_addr, True)
    return None

def find(img, text_end, ro_off, data_off, name):
    """(main's offset of the TAutoConsoleVariable registered under name, or (offset, True) for FAutoConsoleVariableRef, reason), or (None, why not); why starts '[RED] ' when the name is registered at more than one object"""
    word = lambda a: struct.unpack_from('<I', img, a)[0]
    objs = set()
    for z in (2, 4):   # TCHAR: UTF-16 (UE 4.2x and 5), UTF-32 (older Switch builds)
        pat = name.encode('utf-16-le' if z == 2 else 'utf-32-le') + b'\0' * z
        s = img.find(pat, ro_off, data_off)
        while s >= 0:
            if s % z == 0:
                # its references: add xD, xN, #lo (after an adrp xN of its page, at most 5 words before)
                lo = s & 0xFFF
                b1 = b''.join(re.escape(bytes([(lo & 0x3F) << 2 | r])) for r in range(4))   # imm bits 0-5 and the top two bits of Xn
                pat_add = re.compile(rb'(?=[' + b1 + rb']' + re.escape(bytes([lo >> 6])) + rb'\x91)')   # a lookahead: an unaligned match must not hide an aligned one
                for m in pat_add.finditer(img, 1, text_end):
                    j = m.start() - 1
                    if j % 4: continue
                    a = add_imm(word(j))
                    if not a or a[2] != lo: continue
                    if not any(is_adrp(word(i)) and word(i) & 31 == a[1] and adrp_page(word(i), i) == s & ~0xFFF for i in range(max(0, j - 20), j, 4)): continue
                    o = registered_at(word, text_end, j, data_off)
                    if o is not None: objs.add(o)
            s = img.find(pat, s + z, data_off)
    if not objs: return None, f'{name}: not registered'
    if len(objs) > 1: return None, f'[RED] {name}: registered at {len(objs)} objects (' + ', '.join(f'{o:#x}' for o, _ in sorted(objs)) + ')'
    o, is_ref = objs.pop()
    if is_ref: return (o, True), f'{name} (ref) at {o:#x}'
    return o, f'{name} at {o:#x}'

def find_all(img, text_end, ro_off, data_off):
    """{name: offset} of the NAMES registered once, and the reasons of those not found (a [RED] one first)"""
    word = lambda a: struct.unpack_from('<I', img, a)[0]
    by_lo = {}   # lo -> {page -> set(names)}
    objs = {n: set() for n in NAMES}
    for n in NAMES:
        for z in (2, 4):   # TCHAR: UTF-16 (UE 4.2x and 5), UTF-32 (older Switch builds)
            pat = n.encode('utf-16-le' if z == 2 else 'utf-32-le') + b'\0' * z
            s = img.find(pat, ro_off, data_off)
            while s >= 0:
                if s % z == 0:
                    by_lo.setdefault(s & 0xFFF, {}).setdefault(s & ~0xFFF, set()).add(n)
                s = img.find(pat, s + z, data_off)
    if by_lo:
        # One single pass over 4-byte-aligned add (64-bit, shift=0) words instead of scanning .text per name.
        for m in re.finditer(b'\x91', img[3:text_end:4]):
            j = m.start() * 4
            w = word(j)
            if (w & 0xFF800000) != 0x91000000: continue
            pages = by_lo.get((w >> 10) & 0xFFF)
            if not pages: continue
            rn = (w >> 5) & 31
            checked, o = False, None
            for i in range(max(0, j - 20), j, 4):
                wi = word(i)
                if not is_adrp(wi) or (wi & 31) != rn: continue
                names = pages.get(adrp_page(wi, i))
                if not names: continue
                if not checked:
                    o = registered_at(word, text_end, j, data_off)
                    checked = True
                if o is not None:
                    for n in names: objs[n].add(o)
    found, why = {}, []
    for n in NAMES:
        s_objs = objs[n]
        if not s_objs: why.append(f'{n}: not registered')
        elif len(s_objs) > 1: why.append(f'[RED] {n}: registered at {len(s_objs)} objects (' + ', '.join(f'{o:#x}' for o, _ in sorted(s_objs)) + ')')
        else:
            o, is_ref = next(iter(s_objs))
            found[n] = (o, True) if is_ref else o
    return found, sorted(why, key=lambda r: not r.startswith('[RED] '))

if __name__ == '__main__':
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import nso
    for path in sys.argv[1:]:
        try: m = nso.read(path)
        except nso.Error as e: print(f'{path}\t-\t{e}'); continue
        found, why = find_all(bytes(m.image), m.text_end, m.segments[1][0], m.segments[2][0])
        print(f'{path}\t{m.build_id[:16].hex()}\t' + ', '.join(f'{n} {o:#x}' for n, o in found.items()) + (' | ' + '; '.join(why) if why else ''))
