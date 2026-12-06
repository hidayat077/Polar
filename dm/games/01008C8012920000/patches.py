# Dying Light: Platinum Edition (01008C8012920000): the rewriter's patches of this game's own builds.
# dm/tools/patch_nso.py loads every profile's patches.py; MATCH_STUBS as described there ("Registered patches").
#
# 1-frame pipelined visibility readback for the GPU culling pass (F3 at main+0x42a438 in v0).
#
# Root cause (dying_light_audit_s2_c8da3437.md, dying_light_audit_s2_pipelining_c8da3437.md):
# F3 zeroes each culling group's GPU header through its mapped pointer at prep (main+0x42ae34 and
# siblings), dispatches the cull compute, fences (main+0x42c990), polls, then readbacks header +
# records before building the draw lists. With DM_VK_CMDFENCE_PASS=2 lagging the poll (mask=3,
# 30 fps), the readback lands after the zeroed header upload but before the cull appends retire:
# count == 0 on ~80% of frames, and the final loops iterate zero records, so dynamic objects
# (NPCs, ball, EXIT sign) blink/disappear even when stationary.
#
# Fix, all inside F3 and build-fingerprinted (no host change, profile game_env stays opt-in):
# - Prep cuts: the CPU header copies are no longer zeroed at prep (nop) and the GPU header is
#   zeroed from an immediate (movi), so the previous frame's CPU count/records survive prep.
# - Prep stub (at main+0x42ada8, per sub-object iteration): before either zeroing, read the completed
#   previous frame's GPU header; when count != 0, copy header + min(count,cap)*0x30 records to the
#   CPU copies. count == 0 (GPU still busy) keeps the preserved CPU copies (fixed-A1 fallback).
# - Post-poll stub (at main+0x42ca88): skip the raced GPU readback; run the flags[id] = 7 marking
#   loops over the CPU copies (counts [x28+0x518/0x540/0x568], records [x28+0x3f8/0x430/0x468],
#   flags [x22+0x300/0x318/0x330], id at record+0x20), then rejoin at main+0x42cec4 with the
#   register state the readback blocks would have left (x20/x21/x19 mimicked).
# - Null guard: the 3 final draw loops' blr x23 become bl to a shared stub
#   (cbz x0,ret; br x23; ret), so a despawned object's slot cannot be called through.
# - Consumer bounds guards (152256/131705 crashes): every F3 consumer of an object id
#   indexed flags[id]/obj_ptrs[id] unchecked, relying on id validity at consumption time;
#   the pipeline supplies previous-frame ids, and streaming rebuilds can shrink the arrays
#   across that window. The 3 consumption blocks (0x42d150/310/4c8) and 3 final loops
#   (0x42d5bc/610/664) now branch to per-group guard stubs that check both array pointers
#   non-null and unsigned id < min(obj_size, flags_size) (descriptors are w32 size@+8 /
#   w32 cap@+0xc -- verified at 0x408f08/0x4090b4/0x419b98/0x419cc8 -- sanitized, fallback
#   0x10000), skipping the record/iteration on failure; the consumption guard also skips
#   a null obj (despawned slot) before the [obj+0x2a0/0x2e0]+0x38 byte load.
# The poll loop, fence and timing node are untouched, so PASS=0 keeps the game's own waits.
from nso_asm import ADDI, ADRP, B, BL, BR, CMPR, LDP_POST, LDRX, MOVX, NOP, STP_PRE, STRX

_RET = 0xD65F03C0
_MOVI_V0_16B_0 = 0x4F000400  # movi v0.4s, #0 (zeroes the whole vector register)


def _movz64(rd, imm):
    return 0xD2800000 | (imm << 5) | rd


def _movw(rd, imm):
    return 0x52800000 | (imm << 5) | rd


def _movw_reg(rd, rn):  # mov wd, wn (orr wd, wzr, wn)
    return 0x2A0003E0 | (rn << 16) | rd


def _ldr_w(rt, rn, imm):
    return 0xB9400000 | ((imm // 4) << 10) | (rn << 5) | rt


def _ldr_w_post(rt, rn, imm):
    return 0xB8400400 | ((imm & 0x1FF) << 12) | (rn << 5) | rt


def _str_w_reg(rt, rn, rm):  # str wt, [xn, xm, lsl #2]
    return 0xB8200800 | (rm << 16) | (3 << 13) | (1 << 12) | (rn << 5) | rt


def _ldr_w_reg(rt, rn, rm):  # ldr wt, [xn, xm, lsl #2]
    return 0xB8600800 | (rm << 16) | (3 << 13) | (1 << 12) | (rn << 5) | rt


def _ldr_x_reg3(rt, rn, rm):  # ldr xt, [xn, xm, lsl #3]
    return 0xF8607800 | (rm << 16) | (3 << 13) | (1 << 12) | (rn << 5) | rt


_MOVZ_SAN = 0xD2A00211  # movz x17, #0x10, lsl #16 (sanity bound 0x100000 for descriptor sizes)


def _b_abs(target):
    return lambda pc: B(pc, target)


def _cmp_w_imm(rn, imm):
    return 0x71000000 | (imm << 10) | (rn << 5) | 31


def _cmp_w_reg(rn, rm):
    return 0x6B00001F | (rm << 16) | (rn << 5)


def _subs_w_imm(rd, rn, imm):
    return 0x71000000 | (imm << 10) | (rn << 5) | rd


def _subs_x_imm(rd, rn, imm):
    return 0xF1000000 | (imm << 10) | (rn << 5) | rd


def _csel_w(rd, rn, rm, cond):  # cond: lo = 3
    return 0x1A800000 | (rm << 16) | (cond << 12) | (rn << 5) | rd


def _madd(rd, rn, rm, ra):
    return 0x9B000000 | (rm << 16) | (ra << 10) | (rn << 5) | rd


def _cbz(rt, off, x=True):
    return (0xB4000000 if x else 0x34000000) | (((off // 4) & 0x7FFFF) << 5) | rt


def _cbnz_w(rt, off):
    return 0x35000000 | (((off // 4) & 0x7FFFF) << 5) | rt


def _bcond(off, cond):  # cond: eq=0, ne=1, lo=3
    return 0x54000000 | (((off // 4) & 0x7FFFF) << 5) | cond


def _ldr_x_post(rt, rn, imm=8):
    return 0xF8400400 | ((imm & 0x1FF) << 12) | (rn << 5) | rt


def _str_x_post(rt, rn, imm=8):
    return 0xF8000400 | ((imm & 0x1FF) << 12) | (rn << 5) | rt


def _assemble(words, start):
    out = []
    labels = {}
    seq = []
    for w in words:
        if isinstance(w, str):
            labels[w] = len(seq) * 4
        else:
            seq.append(w)
    for i, w in enumerate(seq):
        pc = start + i * 4
        if isinstance(w, tuple):
            kind = w[0]
            to = start + labels[w[1]] if kind != 'adrp' else 0
            if kind == 'b':
                out.append(B(pc, to))
            elif kind == 'bne':
                out.append(_bcond(to - pc, 1))
            elif kind == 'blo':
                out.append(_bcond(to - pc, 3))
            elif kind == 'bhi':
                out.append(_bcond(to - pc, 8))
            elif kind == 'bhs':
                out.append(_bcond(to - pc, 2))
            elif kind == 'bls':
                out.append(_bcond(to - pc, 9))
            elif kind == 'tbz0':
                out.append(0x36000000 | ((((to - pc) // 4) & 0x3FFF) << 5) | w[2])
            elif kind == 'cbzx':
                out.append(_cbz(w[2], to - pc, x=True))
            elif kind == 'cbzw':
                out.append(_cbz(w[2], to - pc, x=False))
            elif kind == 'cbnzw':
                out.append(_cbnz_w(w[2], to - pc))
            elif kind == 'adrp':
                out.append(ADRP(w[2], pc, w[3]))
            else:
                raise ValueError(kind)
        elif callable(w):
            out.append(w(pc))
        else:
            out.append(w)
    return out


_SAVE8 = [(8, 9), (10, 11), (12, 13), (14, 15), (16, 17), (23, 26), (19, 30)]


def _save(a):
    for t, t2 in _SAVE8:
        a.append(STP_PRE(t, t2, 31, -16))


def _restore(a):
    for t, t2 in reversed(_SAVE8):
        a.append(LDP_POST(t, t2, 31, 16))


def _prep_stub_words():
    """Copy the previous frame's completed header+records (group of the current prep iteration)
    from the GPU mapped buffers to the CPU copies, before prep zeroes the GPU headers.
    Entry: x9 = entry (x28 + idx*0x28), x28 = base. The group index comes from the guest's own
    stack slot [sp,#0xe0] (sxtw w20 stored at main+0x42a9c8, the same source the guest's prep
    madd loads into x18) -- never raw x18: hand-emitted code is not rewritten to the K18 slot,
    so raw x18 would read Android's Shadow Call Stack pointer. Returns to site+4 after the
    original add x23,x9,#0x4a0."""
    w = []
    w.append(LDRX(17, 31, 0xE0 // 8))  # idx = [sp,#0xe0] into x17, before our own pushes move sp
    _save(w)
    # Primed sentinel: CPU header word1 [x9,#0x520] is kept at 1 by this stub once the GPU header
    # has been through one prep zeroing. On the very first call for an owner/group the GPU header
    # may hold recycled pool garbage (count included); skip the copy, set the sentinel, and let
    # this iteration's prep zeroing prime the buffer for the next frame.
    w += [_ldr_w(10, 9, 0x520), ('cbnzw', 'primed', 10), _movw(10, 1), STRX(10, 9, 0x520 // 8),
          STRX(31, 9, 0x518 // 8), ('b', 'done'),  # unprimed: also zero CPU count (may hold stale garbage)
          'primed']
    # extra header (16B) for this group, if its buffer and mapping exist
    w += [LDRX(10, 9, 0x4B0 // 8), ('cbzx', 'main', 10), LDRX(11, 10, 15), ('cbzx', 'main', 11),
          LDRX(10, 11, 0), STRX(10, 9, 0x4A0 // 8), LDRX(10, 11, 1), STRX(10, 9, 0x4A8 // 8)]
    w.append('main')
    w += [LDRX(10, 9, 0x528 // 8), ('cbzx', 'zero_done', 10), LDRX(11, 10, 15), ('cbzx', 'zero_done', 11),
          _ldr_w(12, 11, 0), ('cbzw', 'done', 12), _movw_reg(14, 12),  # count -> w14 (survives the madd)
          _movz64(13, 0x38), _madd(12, 17, 13, 28),          # x12 = x28 + idx*0x38
          _ldr_w(15, 12, 0x400), _cmp_w_reg(14, 15), ('bhi', 'zero_done', 14, 15),    # count > cap: uninitialized/garbage, reject
          LDRX(10, 11, 0), STRX(10, 9, 0x518 // 8), LDRX(10, 11, 1), STRX(10, 9, 0x520 // 8),
          _movw(10, 1), STRX(10, 9, 0x520 // 8),             # restore primed sentinel over copied word1
          LDRX(13, 12, 0x410 // 8), ('cbzx', 'zero_done', 13),    # records buffer object
          LDRX(16, 13, 15), ('cbzx', 'zero_done', 16),            # src mapped
          LDRX(17, 12, 0x3F8 // 8), ('cbzx', 'zero_done', 17),    # dst CPU records ptr
          _movz64(15, 0x30), _madd(14, 14, 15, 31),           # bytes = count*0x30 (count <= cap checked)
          ('cbzx', 'done', 14),
          'copy', _ldr_x_post(10, 16), _str_x_post(10, 17), _subs_x_imm(14, 14, 8), ('bne', 'copy'),
          ('b', 'done'),  # fallthrough from a completed copy must not enter zero_done
          'zero_done', STRX(31, 9, 0x518 // 8),  # invalid/unprimed GPU data: never leave a stale count
          'done']
    _restore(w)
    w += [ADDI(23, 9, 0x4A0)]  # the original instruction at the site
    return w


def _postpoll_stub_words():
    """flags[id] = 7 loops over the CPU copies (all 3 groups), bounds-checked, then mimic the
    register state the readback blocks leave at the merge (x20 = x28+0x568, x21 = [x28+0x480],
    x19 = table page x28+0x480 reload). Bounds: the descriptors' w32 size at [x22+desc+#8]
    cross-checked against w32 cap at +0xc and sanitized (size <= 0x100000, cap >= size;
    fallback 0x10000), taken as min(flags_size, obj_size), so a corrupt/stale id can never
    write out of bounds. Layout verified at 0x408f08 (register: size@0x2c0/cap@0x2c4),
    0x4090b4 (size@0x308/cap@0x30c), 0x419b98 (alloc: cap=100 w-stores) and 0x419cc8
    (ctor: w32 size zeroing) -- +8 is a 32-bit size, not a 64-bit length/end pointer."""
    w = []
    _save(w)
    for g in range(3):
        hc, rc, fc = 0x518 + g * 0x28, 0x3F8 + g * 0x38, 0x300 + g * 0x18
        oc = 0x2B8 + g * 0x18  # object-pointer array for this group (final loops index it by id)
        loop, nxt, zero, umax, omax, omin = (f'loop{g}', f'next{g}', f'zero{g}', f'umax{g}',
                                            f'omax{g}', f'omin{g}')
        # bounds: w32 size@+8 (cross-checked vs w32 cap@+0xc, sanity <= 0x100000 in x17),
        # min(flags_size, obj_size); a descriptor that fails the checks falls back to 0x10000.
        w += [_ldr_w(12, 28, hc), _cmp_w_imm(12, 1), ('blo', nxt), _movw_reg(13, 12),
              LDRX(10, 28, rc // 8), LDRX(9, 22, fc // 8), ('cbzx', zero, 9),
              _MOVZ_SAN,
              _ldr_w(14, 22, fc + 8), _ldr_w(15, 22, fc + 0xC), _cmp_w_reg(15, 14), ('blo', umax),
              CMPR(14, 17), ('bhi', umax), ('b', omin),
              umax, 0xD2A0002E,
              omin, _ldr_w(16, 22, oc + 8), _ldr_w(15, 22, oc + 0xC), _cmp_w_reg(15, 16), ('blo', omax),
              CMPR(16, 17), ('bhi', omax), ('b', 'omin2' + str(g)),
              omax, 0xD2A00030,
              'omin2' + str(g), CMPR(14, 16), ('bls', 'loopsetup' + str(g)), MOVX(14, 16),
              ('b', 'loopsetup' + str(g)),
              'loopsetup' + str(g), _movw(11, 7), ADDI(10, 10, 0x20),
              loop, _ldr_w_post(12, 10, 0x30), _cmp_w_reg(12, 14), ('bhs', zero), _str_w_reg(11, 9, 12),
              _subs_w_imm(13, 13, 1), ('bne', loop), ('b', nxt),  # completed loop must not fall into zero
              zero, STRX(31, 28, hc // 8),  # corrupt/stale ids: zero the group count so the original final loops skip it
              nxt]
    _restore(w)
    w += [ADDI(20, 28, 0x568), LDRX(21, 28, 0x480 // 8), ('adrp', 'page', 19, 0x389C000), 'page']
    return w


def _bound_words(oc, fc, idreg):
    """Shared bound sequence for the consumer guards: x14 = sanitized
    min(obj_size, flags_size) from the w32 size@+8 / cap@+0xc descriptor fields
    (sanity 0x100000 in x17, fallback 0x10000), then unsigned-compare idreg against it;
    on failure branch to the local 'tail' trampoline (the rewriter rebases absolute
    conditional branches, so tails are reached via a local label + unconditional B).
    Clobbers only x13-x15, x17 (all dead at both guard sites); preserves x0 and every
    live register of the caller."""
    return [_MOVZ_SAN,
            _ldr_w(14, 22, oc + 8), _ldr_w(15, 22, oc + 0xC), _cmp_w_reg(15, 14), ('blo', 'ofb'),
            CMPR(14, 17), ('bhi', 'ofb'), ('b', 'ochk'),
            'ofb', 0xD2A0002E,
            'ochk', _ldr_w(15, 22, fc + 8), _ldr_w(13, 22, fc + 0xC), _cmp_w_reg(13, 15), ('blo', 'ffb'),
            CMPR(15, 17), ('bhi', 'ffb'), ('b', 'min'),
            'ffb', 0xD2A0002F,
            'min', CMPR(14, 15), ('bls', 'idchk'), MOVX(14, 15),
            'idchk', CMPR(idreg, 14), ('bhs', 'tail')]


def _cons_guard_words(oc, fc, tail, rejoin):
    """Consumption-loop guard (replaces the loop's `ldr w11,[x24,x8,lsl#2]`).
    Entry contract (all blocks): x8=index, x24=id copy buffer, x22=mgr, x16/x26/x28 live.
    Loads the id, checks obj_ptrs/flags non-null and id < min(obj_size, flags_size),
    loads obj = obj_ptrs[id] and checks it non-null, then rejoins at the instruction
    after the original obj load. Any failure branches to the loop tail (the
    `ldr x0,[sp,#0x110]` entry, so the head's cbz x0 sees the same value as the
    original fallthrough). Clobbers only x11-x15, x17 (dead at the site)."""
    return [_ldr_w_reg(11, 24, 8),
            LDRX(12, 22, oc // 8), ('cbzx', 'tail', 12),
            LDRX(13, 22, fc // 8), ('cbzx', 'tail', 13),
            *_bound_words(oc, fc, 11),
            LDRX(12, 22, oc // 8), _ldr_x_reg3(12, 12, 11), ('cbzx', 'tail', 12),
            _b_abs(rejoin),
            'tail', _b_abs(tail)]


def _final_guard_words(oc, fc, tailnext, rejoin):
    """Final-loop guard (replaces the loop's `ldr w9,[x9,x8,lsl#2]` flags load).
    Entry contract: x8=id (sign-extended by ldrsw, so the unsigned compare rejects
    negative ids), x9=flags ptr, x22=mgr, x23/x26/x28 live. Checks flags/obj_ptrs
    non-null and id < min(obj_size, flags_size), then executes the original flags load
    and tbz bit0 test, rejoining at the obj-pointer load. Any failure branches to the
    next-record tail. Clobbers only x9 (as the original load), x12-x15, x17."""
    return [('cbzx', 'tail', 9),
            LDRX(12, 22, oc // 8), ('cbzx', 'tail', 12),
            *_bound_words(oc, fc, 8),
            _ldr_w_reg(9, 9, 8), ('tbz0', 'tail', 9),
            _b_abs(rejoin),
            'tail', _b_abs(tailnext)]


def dl_s2_pipeline(ctx):
    base = ctx.base
    prep_site = base + 0x970        # main+0x42ada8 add x23,x9,#0x4a0 (before block 1 zeroing)
    post_site = base + 0x2650       # main+0x42ca88 adrp (first readback insn)
    merge = base + 0x2A8C           # main+0x42cec4 (after group C flags loop)
    ctx.site(prep_site, '37811291')
    ctx.site(base + 0x97C, '3f5502f9')   # str xzr,[x9,#0x4a8]
    ctx.site(base + 0x980, '3f5102f9')   # str xzr,[x9,#0x4a0]
    ctx.site(base + 0x994, 'e002c03d')   # ldr q0,[x23]
    ctx.site(base + 0x9DC, '3f9102f9')   # str xzr,[x9,#0x520]
    ctx.site(base + 0x9E0, '3f8d02f9')   # str xzr,[x9,#0x518]
    ctx.site(base + 0x9F4, 'e002c03d')   # ldr q0,[x23]
    ctx.site(post_site, 'a85001b0')
    for off in (0x3198, 0x31EC, 0x3240):
        ctx.site(base + off, 'e0023fd6')  # blr x23
    # consumer guard intercept sites: consumption id loads and final-loop flags loads
    for off in (0x2D18, 0x2ED8, 0x3090):
        ctx.site(base + off, '0b7b68b8')   # ldr w11,[x24,x8,lsl#2]
    for off in (0x3184, 0x31D8, 0x322C):
        ctx.site(base + off, '297968b8')   # ldr w9,[x9,x8,lsl#2]

    prep_start = ctx.here()
    for word in _assemble(_prep_stub_words(), prep_start):
        ctx.emit(word)
    ctx.emit(B(ctx.here(), prep_site + 4))

    post_start = ctx.here()
    for word in _assemble(_postpoll_stub_words(), post_start):
        ctx.emit(word)
    ctx.emit(B(ctx.here(), merge))

    guard_start = ctx.here()
    ctx.emit(_cbz(0, 8))   # cbz x0, +8 (ret)
    ctx.emit(BR(23))       # br x23 (tail-call the draw vfunc)
    ctx.emit(_RET)

    # consumer bounds guards: per group, consumption (tail = ldr x0,[sp,#0x110] loop-tail
    # entry; rejoin after the original obj load) and final loop (tail = next-record add;
    # rejoin at the obj-pointer load). Descriptors: obj 0x2B8+g*0x18, flags 0x300+g*0x18.
    cons_starts, final_starts = [], []
    _cons = [(0x2D18, 0x2D88, 0x2D24), (0x2ED8, 0x2F48, 0x2EE4), (0x3090, 0x3100, 0x309C)]
    _fin = [(0x3184, 0x3168, 0x318C), (0x31D8, 0x31BC, 0x31E0), (0x322C, 0x3210, 0x3234)]
    for g, (site_off, tail_off, rejoin_off) in enumerate(_cons):
        start = ctx.here()
        for word in _assemble(_cons_guard_words(0x2B8 + g * 0x18, 0x300 + g * 0x18,
                                                base + tail_off, base + rejoin_off), start):
            ctx.emit(word)
        cons_starts.append((base + site_off, start))
    for g, (site_off, tail_off, rejoin_off) in enumerate(_fin):
        start = ctx.here()
        for word in _assemble(_final_guard_words(0x2B8 + g * 0x18, 0x300 + g * 0x18,
                                                 base + tail_off, base + rejoin_off), start):
            ctx.emit(word)
        final_starts.append((base + site_off, start))

    # prep blocks 1 (extra header) and 2 (group header): keep the CPU copies, zero GPU from immediate
    for off in (0x97C, 0x980, 0x9DC, 0x9E0):
        ctx.put(base + off, [NOP], 's2 pipeline: preserve CPU header copy at prep')
    for off in (0x994, 0x9F4):
        ctx.put(base + off, [_MOVI_V0_16B_0], 's2 pipeline: zero GPU header from immediate, not the CPU copy')
    ctx.put(prep_site, [B(prep_site, prep_start)], 's2 pipeline: copy previous frame header+records before prep zeroing')
    ctx.put(post_site, [B(post_site, post_start)], 's2 pipeline: flags from CPU copies instead of raced GPU readback')
    for off in (0x3198, 0x31EC, 0x3240):
        ctx.put(base + off, [BL(base + off, guard_start)], 's2 pipeline: null-guard draw call on stale ids')
    for site, start in cons_starts:
        ctx.put(site, [B(site, start)], 's2 pipeline: bounds/null-guard consumption obj load')
    for site, start in final_starts:
        ctx.put(site, [B(site, start)], 's2 pipeline: bounds-guard final-loop flags/obj loads')


MATCH_STUBS = {'main': [
    {'name': 's2 1-frame pipelined visibility readback',
     'size': 14080,
     'fingerprints': ['3b081773bdcd0dc7a1deb9c6773cf2ae5411834a6ce427b651fc1101feb82055'],
     'stub': dl_s2_pipeline},
]}

# Scheduler worker-scan lost-wakeup guard (dying_light_audit_livelock3_50d329ce.md):
# the barrier's worker scan (0x261324+) signals a sleeping worker only when BOTH its
# state word [group+idx*4+0x40c8] and its waiting byte [group+idx+0x4394] are nonzero.
# A worker asleep in WaitLightEvent on its own event has state word 0 (its normal
# idle state; the words are initialized to 1 at group construction, 0x260614+), so
# the scan never signals it and the main thread self-loops in pass 2 (enqueues and
# pops its own nodes, callback bypassed by the mask test) - the frame-970 freeze
# under DM_VK_CMDFENCE_PASS=2. Nopping only the state-word gate leaves the waiting
# byte gate (set at 0x260cd0 immediately before WaitLightEvent, cleared at 0x260d34
# on wake) as the publication check, so only genuinely waiting workers are signalled.
_g_scan = 'scheduler worker-scan lost-wakeup guard: signal waiting workers regardless of state word'
MATCH_CUTS = {'main': [
    {'name': 'scheduler worker-scan lost-wakeup guard',
     'size': 2272, 'fingerprints': ['2c46778b98541cc2b93be76d86238b3fd8a034b6be4b7e4c08acbae06d769146'], 'cuts': [
        (0x3AC, '8a000034', '1f2003d5', _g_scan + ' (worker 0)'),
        (0x3D4, '8a000034', '1f2003d5', _g_scan + ' (worker 1)'),
        (0x3FC, '8a000034', '1f2003d5', _g_scan + ' (worker 2)'),
        (0x424, '8a000034', '1f2003d5', _g_scan + ' (worker 3)'),
        (0x450, '8a000034', '1f2003d5', _g_scan + ' (workers 4+)'),
    ]},
]}

BINDING = [
    {'what': 's2 1-frame pipelined visibility readback (prep copy + post-poll flags + draw null-guard + consumer bounds guards)',
     'now': 'game', 'goal': 'game', 'purpose': 'runtime',
     'why': "the game's culling pass zeroes its GPU count header at record time and readbacks it after a fence poll; with the host's lagged wait the readback races the cull appends and sees count 0, so the final loops draw nothing. No general host rule can preserve the game's previous visibility set; the pipeline is this game's own buffers and register contract, function-matched on F3. The consumer guards exist because every F3 id consumer indexed flags/obj_ptrs unchecked: with previous-frame ids supplied under lagged timing and arrays rebuilt by streaming during transitions, a stale or torn id is a hard crash (0x42d158 at frame ~1205, 0x42d624 on entry to gameplay) instead of a skipped draw",
     'checked': 'v0 main 8c93b930: complete F3 disassembly (prep zeroing 0x42ada8-0x42ae34, fence/poll 0x42c990/0x42ca08, readbacks 0x42ca88-0x42cec4, consumption blocks 0x42d010/208/3c8, final loops 0x42d5ac-0x42d680); array descriptor layout verified w32 size@+8 / w32 cap@+0xc at 0x408f08/0x4090b4 (register+grow), 0x419b98 (alloc), 0x419cc8 (ctor); rewritten with patch_nso.py --target android and stub bytes disassembly-checked; validated on device 2026-12-06 (5738+ frame soak with PASS=2 LAG_SITES=3, zero crashes/freezes, ~30 fps indoor/medium, 18-22 fps heavy outdoor)'},
    {'what': 'scheduler worker-scan lost-wakeup guard (nop state-word gates in 0x260f94 worker scan)',
     'now': 'game', 'goal': 'game', 'purpose': 'runtime',
     'why': "the job barrier's worker scan signals a sleeping worker only when both its state word [+0x40c8] and waiting byte [+0x4394] are nonzero; a worker blocked in WaitLightEvent on its own event normally has state word 0, so the scan never wakes it and the submitting thread self-loops enqueueing/popping its own nodes (frame-970 freeze under lagged SyncWait). The waiting byte alone is the publication check (set immediately before WaitLightEvent, cleared on wake); a general host rule cannot fix guest scan logic",
     'checked': 'v0 main 8c93b930: +0x40c8 word initialized to 1 at group construction (0x260614+), waiting byte set/cleared around WaitLightEvent (0x260cd0/0x260d34), all five gate-1 cbz sites disassembly-verified (0x261340/0x261368/0x261390/0x2613b8/0x2613e4); rewritten with patch_nso.py --target android; validated in the same 2026-12-06 on-device soak (no frame-970-style freeze in 5738+ frames)'},
]
