"""Guilty Gear Strive: build the recv packet sub-objects without the online subsystem."""

# The constructor at main+0xc336d8 (the "recv packet" thread sub-objects built twice by the outer
# constructor at main+0xc0d4e8, calls at +0xc0d6a8 and +0xc0d6b8) calls a virtual at vtable +0x20
# on its second argument: the online-subsystem object the singleton getter at main+0xc0e960
# returned. With Epic Online Services refused (the host never loads an online SDK's NRO), the
# game's EOS platform is never created, the getter returns null, and the call's first load
# (ldr x8, [x20] at main+0xc337f0) faults. The guard clears x0 first (as the result the cleanup
# after the call stores, and its flags keep the FString append's grow branch untaken exactly as
# the append check did: the append is 4 wide into the 4 the init reserved), loads the "UE4"
# argument string from rodata one instruction earlier than the movz/movk sequence did, and skips
# the call to the cleanup after it when the argument is null. The non-null path is unchanged.
#
# The outer constructor then stores that same null getter result (its first argument, saved at
# main+0xc0d510) as the first word of the pair at +0x180 (main+0xc0dc24) and calls three more
# virtuals on it (+0x28 at main+0xc0df94, +0x88 at main+0xc0e080, +0xc8 at main+0xc0e1d0), each
# returning a pointer pair by value into the stack temp at fp-0x10 that the following code
# inserts into a list node. Each site gets the same guard: preset the return buffer in x8 from
# the already computed temp address, branch over the call when the pair's object is null, and
# let the insertion store the zeroed temp (the first site zeroes it, the later insertions'
# consumption left it zero, and the list nodes' old words are the fresh allocation's zeros the
# original code already relies on). Two slots are borrowed: the first site's temp zeroing and
# buffer preset replace two int zero-initialisations whose fields keep the fresh allocation's
# zeros, and the second site's preset replaces the blr of a refcount-release tail the offline
# path never reaches (it is entered only with a non-null control word). The third site\'s
# end-pointer compare then sees the stale x20 instead of the temp address; neither the node
# end nor a stale control word is the stack temp, so the insertion proceeds as before.
# The stored pair\'s first word (the +0x28 call\'s result, kept in the list node at +0x24e78)
# is then the container five further registrations add prototype objects to (arrays at its
# +0x188, +0x128, +0x170, +0x80 and +0x68, each a call to main+0x802e28 guarded only by the
# prototype\'s own null check). Each registration gets the same guard in the slot that check
# occupied: compute the container one instruction earlier, branch to the prototype cleanup
# after the call when the container object is null; the skipped check fired only on
# allocation failure of the prototype.
# The constructor\'s tail then fetches the lobby interface: the pair object\'s field at +0x140
# (the EOS platform handle the wrapper stored), its +8 word passed to
# EOS_Platform_GetLobbyInterface, the result kept at +0x24ea8. The same guard applies there:
# the field offset is preset in the callee-saved x22 (dead at the tail) in a slot borrowed
# from the prototype cleanup\'s free call, which the offline path never reaches, and the
# fetch is skipped to the epilogue when the pair object is null, leaving the member at the
# allocation\'s zero.
# Underneath the guards, the platform create itself (the one call site, main+0x9e42f4) is cut
# to return a dummy handle: the singleton object at main+0x77b2140, which the wrapper treats
# as opaque (it stores it and passes it to EOS calls whose stubs ignore it, and the tail\'s
# lobby fetch reads its +8 word, the singleton\'s zero second word). With a handle the
# wrapper builds its objects for real; the guards then fire only where a still-null EOS
# interface or wrapper result would be dereferenced.
CUTS = {
  # v524288 (display 1.08) main: the recv packet constructor's call on its online-subsystem argument,
  # and the outer constructor\'s three calls on the stored pair\'s object
  '2167621035d65f3ef051134f64a9fec5': [
    (0xc337c8, '3f01086b', 'e0031faa', 'recv packet guard: cmp w9, w8 (the append check) → mov x0, xzr (the null result; the flags keep b.le taken, as the check did)'),
    (0xc337e0, 'a90a80d2', 'c98a02d0', 'recv packet guard: mov x9, #0x55 → adrp x9, main+0x5d8d000 (the "UE4" string in rodata)'),
    (0xc337e4, 'a908a0f2', '294141f9', 'recv packet guard: movk x9, #0x45, lsl #16 → ldr x9, [x9, #0x280] (the "UE4" string)'),
    (0xc337e8, '8906c0f2', '090100f9', 'recv packet guard: movk x9, #0x34, lsl #32 → str x9, [x8] (the "UE4" store, one instruction earlier)'),
    (0xc337ec, '090100f9', '140100b4', 'recv packet guard: the "UE4" store → cbz x20, main+0xc3380c (skip the call on a null online-subsystem argument, to its cleanup)'),
    (0xc0df84, 'ff7600b9', 'bf7f3fa9', 'recv packet guard: str wzr, [x23, #0x74] → stp xzr, xzr, [x29, #-0x10] (zero the returned-pair temp the skipped call would have written; the field keeps the fresh allocation\'s zero)'),
    (0xc0df88, '7f9a08b9', 'e80314aa', 'recv packet guard: str wzr, [x19, #0x898] → mov x8, x20 (preset the call\'s return buffer, the temp at fp-0x10; the field keeps the fresh allocation\'s zero)'),
    (0xc0df94, '080040f9', '800000b4', 'recv packet guard: ldr x8, [x0] → cbz x0, main+0xc0dfa4 (skip the +0x28 call on the null pair object, to its insertion)'),
    (0xc0df98, '091540f9', '090040f9', 'recv packet guard: ldr x9, [x8, #0x28] → ldr x9, [x0] (the vtable, one instruction later)'),
    (0xc0df9c, 'a84300d1', '291540f9', 'recv packet guard: sub x8, x29, #0x10 → ldr x9, [x9, #0x28] (the +0x28 virtual; the buffer is preset in x8)'),
    (0xc0e078, '00013fd6', 'a84300d1', 'recv packet guard: the release tail\'s blr x8 → sub x8, x29, #0x10 (preset the next call\'s return buffer; the tail is a refcount release the offline path never reaches)'),
    (0xc0e080, '080040f9', '800000b4', 'recv packet guard: ldr x8, [x0] → cbz x0, main+0xc0e090 (skip the +0x88 call on the null pair object, to its insertion; the temp is already zero)'),
    (0xc0e084, '094540f9', '090040f9', 'recv packet guard: ldr x9, [x8, #0x88] → ldr x9, [x0] (the vtable, one instruction later)'),
    (0xc0e088, 'a84300d1', '294540f9', 'recv packet guard: sub x8, x29, #0x10 → ldr x9, [x9, #0x88] (the +0x88 virtual; the buffer is preset in x8)'),
    (0xc0e1cc, 'b44300d1', 'a84300d1', 'recv packet guard: sub x20, x29, #0x10 → sub x8, x29, #0x10 (preset the call\'s return buffer in x8; the end-pointer compare then sees the stale x20, never the node end)'),
    (0xc0e1d0, '080040f9', '800000b4', 'recv packet guard: ldr x8, [x0] → cbz x0, main+0xc0e1e0 (skip the +0xc8 call on the null pair object, to its insertion; the temp is already zero)'),
    (0xc0e1d4, '096540f9', '090040f9', 'recv packet guard: ldr x9, [x8, #0xc8] → ldr x9, [x0] (the vtable, one instruction later)'),
    (0xc0e1d8, 'a84300d1', '296540f9', 'recv packet guard: sub x8, x29, #0x10 → ldr x9, [x9, #0xc8] (the +0xc8 virtual; the buffer is preset in x8)'),
    (0xc0e354, 'a9035ff8', '80220691', 'recv packet guard: ldur x9, [x29, #-0x10] → add x0, x20, #0x188 (the first registration\'s container, one instruction earlier; the temp\'s null check it carried only fires on allocation failure)'),
    (0xc0e358, 'a90000b4', 'b40000b4', 'recv packet guard: cbz x9, main+0xc0e36c → cbz x20, main+0xc0e36c (skip the registration when the stored pair\'s object is null, to the prototype\'s cleanup)'),
    (0xc0e35c, '80220691', 'a14300d1', 'recv packet guard: add x0, x20, #0x188 → sub x1, x29, #0x10 (the registration\'s temp argument)'),
    (0xc0e360, 'a14300d1', 'b2d2ef97', 'recv packet guard: sub x1, x29, #0x10 → bl main+0x802e28 (the registration add, one instruction earlier)'),
    (0xc0e364, 'b1d2ef97', 'a8835fb8', 'recv packet guard: bl main+0x802e28 → ldur w8, [x29, #-8] (the count reload the original holds after the call)'),
    (0xc0e480, 'a9035ff8', '80a20491', 'recv packet guard: ldur x9, [x29, #-0x10] → add x0, x20, #0x128 (the second registration\'s container, one instruction earlier)'),
    (0xc0e484, 'a90000b4', 'b40000b4', 'recv packet guard: cbz x9, main+0xc0e498 → cbz x20, main+0xc0e498 (skip the registration when the stored pair\'s object is null)'),
    (0xc0e488, '80a20491', 'a14300d1', 'recv packet guard: add x0, x20, #0x128 → sub x1, x29, #0x10 (the registration\'s temp argument)'),
    (0xc0e48c, 'a14300d1', '67d2ef97', 'recv packet guard: sub x1, x29, #0x10 → bl main+0x802e28 (the registration add, one instruction earlier)'),
    (0xc0e490, '66d2ef97', 'a8835fb8', 'recv packet guard: bl main+0x802e28 → ldur w8, [x29, #-8] (the count reload the original holds after the call)'),
    (0xc0e5ac, 'a9035ff8', '80c20591', 'recv packet guard: ldur x9, [x29, #-0x10] → add x0, x20, #0x170 (the third registration\'s container, one instruction earlier)'),
    (0xc0e5b0, 'a90000b4', 'b40000b4', 'recv packet guard: cbz x9, main+0xc0e5c4 → cbz x20, main+0xc0e5c4 (skip the registration when the stored pair\'s object is null)'),
    (0xc0e5b4, '80c20591', 'a14300d1', 'recv packet guard: add x0, x20, #0x170 → sub x1, x29, #0x10 (the registration\'s temp argument)'),
    (0xc0e5b8, 'a14300d1', '1cd2ef97', 'recv packet guard: sub x1, x29, #0x10 → bl main+0x802e28 (the registration add, one instruction earlier)'),
    (0xc0e5bc, '1bd2ef97', 'a8835fb8', 'recv packet guard: bl main+0x802e28 → ldur w8, [x29, #-8] (the count reload the original holds after the call)'),
    (0xc0e6d8, 'a9035ff8', '80020291', 'recv packet guard: ldur x9, [x29, #-0x10] → add x0, x20, #0x80 (the fourth registration\'s container, one instruction earlier)'),
    (0xc0e6dc, 'a90000b4', 'b40000b4', 'recv packet guard: cbz x9, main+0xc0e6f0 → cbz x20, main+0xc0e6f0 (skip the registration when the stored pair\'s object is null)'),
    (0xc0e6e0, '80020291', 'a14300d1', 'recv packet guard: add x0, x20, #0x80 → sub x1, x29, #0x10 (the registration\'s temp argument)'),
    (0xc0e6e4, 'a14300d1', 'd1d1ef97', 'recv packet guard: sub x1, x29, #0x10 → bl main+0x802e28 (the registration add, one instruction earlier)'),
    (0xc0e6e8, 'd0d1ef97', 'a8835fb8', 'recv packet guard: bl main+0x802e28 → ldur w8, [x29, #-8] (the count reload the original holds after the call)'),
    (0xc0e7f8, 'a9035ff8', '80a20191', 'recv packet guard: ldur x9, [x29, #-0x10] → add x0, x20, #0x68 (the fifth registration\'s container, one instruction earlier)'),
    (0xc0e7fc, 'a90000b4', 'b40000b4', 'recv packet guard: cbz x9, main+0xc0e810 → cbz x20, main+0xc0e810 (skip the registration when the stored pair\'s object is null)'),
    (0xc0e800, '80a20191', 'a14300d1', 'recv packet guard: add x0, x20, #0x68 → sub x1, x29, #0x10 (the registration\'s temp argument)'),
    (0xc0e804, 'a14300d1', '89d1ef97', 'recv packet guard: sub x1, x29, #0x10 → bl main+0x802e28 (the registration add, one instruction earlier)'),
    (0xc0e808, '88d1ef97', 'a8835fb8', 'recv packet guard: bl main+0x802e28 → ldur w8, [x29, #-8] (the count reload the original holds after the call)'),
    (0xc0e890, '00013fd6', '16d58952', 'recv packet guard: the cleanup\'s blr x8 → mov w22, #0x4ea8 (preset the low half of the tail\'s field offset in the callee-saved x22, dead here; the cleanup is the prototype free the offline path never reaches)'),
    (0xc0e898, '08a140f9', 'c80000b4', 'recv packet guard: ldr x8, [x8, #0x140] → cbz x8, main+0xc0e8b0 (skip the lobby interface fetch on a null pair object, to the epilogue)'),
    (0xc0e89c, '000540f9', '08a140f9', 'recv packet guard: ldr x0, [x8, #8] → ldr x8, [x8, #0x140] (the platform handle field, one instruction later)'),
    (0xc0e8a0, '44ace994', '000540f9', 'recv packet guard: bl EOS_Platform_GetLobbyInterface → ldr x0, [x8, #8] (the platform handle, one instruction later)'),
    (0xc0e8a4, '08d58952', '43ace994', 'recv packet guard: mov w8, #0x4ea8 → bl EOS_Platform_GetLobbyInterface (one instruction earlier)'),
    (0xc0e8a8, '4800a072', '5600a072', 'recv packet guard: movk w8, #2, lsl #16 → movk w22, #2, lsl #16 (complete the preset field offset 0x24ea8)'),
    (0xc0e8ac, '606a28f8', '606a36f8', 'recv packet guard: str x0, [x19, x8] → str x0, [x19, x22] (store the lobby interface through the preset offset)'),
    (0x9e42f4, '7357f294', '606e03d0', 'recv packet guard: bl EOS_Platform_Create → adrp x0, main+0x77b2000 (return a dummy platform handle: the singleton object, opaque to every EOS call the wrapper makes)'),
    (0x9e42f8, '201c00b4', '00000591', 'recv packet guard: cbz x0, main+0x9e467c → add x0, x0, #0x140 (complete the dummy handle; the null check it carried cannot fire)'),
  ],
}

BINDING = [
    {'what': 'offline recv packet construction: skip the online-subsystem calls on a null argument',
     'now': 'build', 'goal': 'game', 'purpose': 'runtime',
     'why': "the recv packet thread constructors call virtuals on the online-subsystem object their getter returned (and the outer constructor on the pair it stores); with EOS refused that object is null (the platform was never created) and each call faults on its first load; the platform create returns a dummy opaque handle so the wrapper builds its objects, and the guards skip the calls that still see null",
     'blocked': 'one build on hand; the constructors lie in a stretch of text with no unwind entries (no FDE covers main+0x7efc48..0x21d0f2c), so no function fingerprint can locate them in another build',
     'checked': 'v524288 main 2167621035d65f3ef051134f64a9fec5 disassembled 2026-12-12: both constructors, the singleton getter (main+0xc0e960, virtual at +0x58), the pair store (main+0xc0dc24) and the three call sites with their insertions; device runs of 2026-12-11 23:58 and 2026-12-12 00:04 fault at main+0xc337f0, the 00:27 run with the inner guard faults at the next site, main+0xc0df94, the 00:46 run with the three site guards faults at the first registration (main+0x802e38 from main+0xc0e368, container at +0x188), the 05:51 run with the registration guards faults at the tail\'s lobby fetch (main+0xc0e898, EOS_Platform_GetLobbyInterface on the null platform), and the 05:58 runs with the dummy handle pass the whole constructor chain to the friends blocked-list check (main+0xc37614, cut in the host since by the nn::friends hooks); the 06:02 run reached gameplay (107 s, frame 3740, stopped by the user)'},
]
