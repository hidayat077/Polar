#include <assert.h>
#include <stdio.h>
#include "../../gfx/vk_android/vka_fbsnap.h"

static vka_fbs_key key(uint64_t serial, uint64_t image, uint32_t w) {
    return (vka_fbs_key){serial, image, 0, 0, w, 64, 38};
}
static vka_fbs_plan reserve(vka_fbs_state *st, vka_fbs_key k, uint64_t bytes) {
    return vka_fbs_reserve(st, VKA_FBS_REUSE, &k, st->sub_id, 0, 1, bytes, 0);
}
static void test_modes(void) {
    assert(vka_fbs_mode(NULL) == 1); assert(vka_fbs_mode("") == 1);
    assert(vka_fbs_mode("0") == 0); assert(vka_fbs_mode("1") == 1);
    assert(vka_fbs_mode("2") == 2); assert(vka_fbs_mode("all") == 2);
    assert(vka_fbs_cap_mib(32) == 32u * 1024 * 1024);
}
static void test_direct_and_reuse(void) {
    vka_fbs_state st; vka_fbs_init(&st, 7);
    assert(vka_fbs_direct(&st, 1, 0, 0)); assert(st.pass_rmask == 1);
    st.pass_wmask = 2;
    assert(!vka_fbs_direct(&st, 1, 1, 0));
    vka_fbs_key k = key(11, 101, 64);
    st.pass_rmask = 0; // the snapshot writers below have no earlier direct reader
    vka_fbs_plan a = reserve(&st, k, 4096);
    assert(a.kind == VKA_FBS_FRESH && a.split && a.fresh && a.slot == 0);
    vka_fbs_note_write(&st, 1);
    vka_fbs_plan b = reserve(&st, k, 0);
    assert(b.kind == VKA_FBS_REUSED && !b.split && !b.fresh && b.slot == 0);
    assert(st.live_bytes == 4096 && st.retired_bytes == 0);
}
static void test_war(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1);
    assert(vka_fbs_direct(&st, 1, 0, 0));
    assert(vka_fbs_war(&st, 1, 1)); vka_fbs_pass_begin(&st);
    assert(vka_fbs_direct(&st, 1, 0, 0));
    vka_fbs_key k = key(1, 1, 64);
    vka_fbs_plan p = vka_fbs_reserve(&st, 1, &k, 1, 0, 1, 4096, 0);
    assert(p.kind == VKA_FBS_FRESH); vka_fbs_pass_begin(&st);
    assert(vka_fbs_direct(&st, 1, 0, 0));
    st.pass_wmask = 1; // writer eligibility for the reused route
    p = vka_fbs_reserve(&st, 1, &k, 1, 0, 1, 0, 0);
    assert(p.kind == VKA_FBS_REUSED && p.split);
}
static void test_clear_and_chmask(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1);
    st.pass_wmask = 1; // loadOp CLEAR, late clear, or mid-pass clear
    assert(!vka_fbs_direct(&st, 1, 0, 0));
    vka_fbs_pass_begin(&st);
    uint8_t wm = 0; // rast_discard, chmask 0, fout mask 0, or fcomp == 0
    assert(vka_fbs_direct(&st, 1, 0, wm)); vka_fbs_note_write(&st, wm);
    assert(st.pass_wmask == 0);
}
static void test_barrier_and_submission(void) {
    vka_fbs_state st; vka_fbs_init(&st, 4); vka_fbs_key k = key(5, 50, 64);
    assert(reserve(&st, k, 100).kind == VKA_FBS_FRESH);
    vka_fbs_note_barrier(&st, 0); assert(st.bar_gen == 1);
    assert(reserve(&st, k, 0).kind == VKA_FBS_REUSED);
    vka_fbs_note_barrier(&st, 0x20); assert(st.bar_gen == 2);
    assert(reserve(&st, k, 0).kind == VKA_FBS_FRESH);
    assert(reserve(&st, k, 0).kind == VKA_FBS_REUSED);
    vka_fbs_submission(&st, 5);
    assert(vka_fbs_reserve(&st, 1, &k, 5, 0, 1, 0, 0).kind == VKA_FBS_FRESH);
}
static void test_pass_cache(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1); vka_fbs_key k = key(5, 50, 64);
    reserve(&st, k, 100); st.pass_wmask = 3; st.pass_rmask = 4;
    vka_fbs_pass_end(&st); assert(!st.pass_wmask && !st.pass_rmask);
    st.pass_wmask = 7; st.pass_rmask = 7; vka_fbs_pass_begin(&st);
    assert(!st.pass_wmask && !st.pass_rmask);
    assert(reserve(&st, k, 0).kind == VKA_FBS_REUSED);
}
static void test_all(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1); vka_fbs_key k = key(5, 50, 64);
    assert(!vka_fbs_direct(&st, 2, 0, 0));
    for (int i = 0; i < 3; i++) {
        vka_fbs_plan p = vka_fbs_reserve(&st, 2, &k, 1, 0, 1, 0, 0);
        assert(p.kind == VKA_FBS_FRESH && p.split && p.fresh);
    }
}
static void test_ring_budget_replacement(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1);
    for (int i = 0; i < 8; i++) {
        vka_fbs_plan p = reserve(&st, key((uint64_t)i + 1, (uint64_t)i + 1, 64), 100);
        assert(p.kind == VKA_FBS_FRESH && p.evicted < 0);
    }
    assert(st.next_slot == 8 && st.live_bytes == 800);
    vka_fbs_plan p = reserve(&st, key(9, 9, 64), 100);
    assert(p.slot == 0 && p.evicted == 0 && st.live_bytes == 800 && st.retired_bytes == 100);
    vka_fbs_retired(&st, 100); assert(!st.retired_bytes);
    vka_fbs_key changed = key(9, 9, 128);
    p = reserve(&st, changed, 200);
    assert(p.evicted == 0 && st.slot[0].w == 128 && st.live_bytes == 900 && st.retired_bytes == 100);
    vka_fbs_retired(&st, 100);
    changed.image = 1000;
    p = reserve(&st, changed, 200);
    assert(p.evicted >= 0); // a new image handle evicts a ring entry, never stale reuse
    vka_fbs_init(&st, 1);
    p = vka_fbs_reserve(&st, 1, &(vka_fbs_key){1,1,0,0,64,64,38}, 1, 0, 1, 600, 1000);
    assert(p.kind == VKA_FBS_FRESH);
    p = vka_fbs_reserve(&st, 1, &(vka_fbs_key){2,2,0,0,64,64,38}, 1, 1, 2, 500, 1000);
    assert(p.kind == VKA_FBS_FALLBACK && p.slot < 0 && st.live_bytes == 600);
    p = vka_fbs_reserve(&st, 1, &(vka_fbs_key){2,2,0,0,64,64,38}, 1, 1, 2, 500, 0);
    assert(p.kind == VKA_FBS_FRESH && p.evicted < 0 && st.live_bytes + st.retired_bytes == 1100);
}
static void test_rebind(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1);
    assert(!vka_fbs_rebind(&st, 0)); // orig -> orig
    assert(vka_fbs_rebind(&st, 1));  // orig -> snap
    assert(vka_fbs_rebind(&st, 1));  // snap -> snap
    assert(vka_fbs_rebind(&st, 0));  // snap -> orig
    assert(!vka_fbs_rebind(&st, 0)); // orig -> orig
}
static void test_split_commit_and_off_steady_state(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1);
    st.pass_wmask = 4; st.pass_rmask = 8;
    uint8_t draw_wmask = 1, draw_rmask = 2;
    vka_fbs_pass_end(&st);
    vka_fbs_pass_begin(&st);
    assert(st.pass_wmask == 0 && st.pass_rmask == 0);
    vka_fbs_draw_commit(&st, draw_wmask, draw_rmask);
    assert(st.pass_wmask == 1 && st.pass_rmask == 2);
    assert(vka_fbs_mode("0") == VKA_FBS_OFF);
    vka_fbs_init(&st, 2);
    assert(!vka_fbs_rebind(&st, 0));
    assert(!vka_fbs_rebind(&st, 0)); // off and non-snapshot draws need no restoration work
}
static void test_cap_underflow(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1);
    vka_fbs_key k = key(1, 1, 64);
    vka_fbs_plan p = vka_fbs_reserve(&st, 1, &k, 1, 0, 1, 1001, 1000);
    assert(p.kind == VKA_FBS_FALLBACK && !st.live_bytes && !st.retired_bytes);
    p = vka_fbs_reserve(&st, 1, &k, 1, 0, 1, UINT64_MAX, 1000);
    assert(p.kind == VKA_FBS_FALLBACK && !st.live_bytes && !st.retired_bytes);
}
static void test_residual_audit(void) {
    const uint32_t both = VKA_FBSNAP_COLOR_BIT | VKA_FBSNAP_DEPTH_BIT;
    for (int loop = 0; loop < 2; loop++) for (int audit = 0; audit < 2; audit++) for (int handled = 0; handled < 2; handled++) {
        vka_fbs_audit a = vka_fbs_audit_gate(both, handled, 0, loop, audit);
        assert(a.unhandled == (handled ? VKA_FBSNAP_DEPTH_BIT : both));
        assert(a.audit_hit == (!loop && audit));
    }
    vka_fbs_audit a = vka_fbs_audit_gate(VKA_FBSNAP_COLOR_BIT, 1, 1, 0, 1);
    assert(a.unhandled == VKA_FBSNAP_COLOR_BIT && a.audit_hit);
    a = vka_fbs_audit_gate(VKA_FBSNAP_COLOR_BIT, 0, 0, 1, 0);
    assert(a.unhandled == VKA_FBSNAP_COLOR_BIT && !a.audit_hit);
    // handled_any == 0 or non-FS colour feedback keeps COLOR_BIT unhandled
    int planned = 1, handled_any = 0, residual = 0, non_fs_fbl_color = 0;
    int gate = planned && handled_any && !residual && !non_fs_fbl_color;
    a = vka_fbs_audit_gate(VKA_FBSNAP_COLOR_BIT, gate, 0, 0, 1);
    assert(a.unhandled == VKA_FBSNAP_COLOR_BIT && a.audit_hit);
    handled_any = 1; non_fs_fbl_color = 1;
    gate = planned && handled_any && !residual && !non_fs_fbl_color;
    a = vka_fbs_audit_gate(VKA_FBSNAP_COLOR_BIT, gate, 0, 0, 1);
    assert(a.unhandled == VKA_FBSNAP_COLOR_BIT && a.audit_hit);
    non_fs_fbl_color = 0;
    gate = planned && handled_any && !residual && !non_fs_fbl_color;
    a = vka_fbs_audit_gate(VKA_FBSNAP_COLOR_BIT, gate, 0, 0, 1);
    assert(a.unhandled == 0 && !a.audit_hit);
}
static void test_pass_sig(void) {
    int32_t cf0[8] = {37, 0, 0, 0, 0, 0, 0, 0};
    int32_t cf1[8] = {43, 0, 0, 0, 0, 0, 0, 0};
    int32_t cf2[8] = {37, 97, 0, 0, 0, 0, 0, 0};
    uint64_t base = vka_fbs_pass_sig(1, 1280, 720, 126, 0, cf0);
    assert(base != 0);
    assert(base == vka_fbs_pass_sig(1, 1280, 720, 126, 0, cf0));
    assert(base != vka_fbs_pass_sig(1, 1920, 720, 126, 0, cf0));
    assert(base != vka_fbs_pass_sig(1, 1280, 1080, 126, 0, cf0));
    assert(base != vka_fbs_pass_sig(1, 1280, 720, 129, 0, cf0));
    assert(base != vka_fbs_pass_sig(1, 1280, 720, 126, 130, cf0));
    assert(base != vka_fbs_pass_sig(1, 1280, 720, 126, 0, cf1));
    assert(base != vka_fbs_pass_sig(2, 1280, 720, 126, 0, cf2));
    // Swapping w/h or formats produces distinct signatures
    assert(vka_fbs_pass_sig(1, 1, 65536, 0, 0, cf0) != vka_fbs_pass_sig(1, 2, 0, 0, 0, cf0));
    assert(vka_fbs_pass_sig(0, 0, 0, 0, 0, NULL) != 0);
}
static void test_no_store_dc_ring(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1);
    assert(st.no_store_dc_n == 0 && st.no_store_dc_next == 0);
    assert(!vka_fbs_no_store_dc_has(&st, 0x1234));
    assert(!vka_fbs_no_store_dc_has(&st, 0));
    vka_fbs_no_store_dc_add(&st, 0);
    assert(st.no_store_dc_n == 0);
    vka_fbs_no_store_dc_add(&st, 100);
    assert(st.no_store_dc_n == 1 && st.no_store_dc_next == 1);
    assert(vka_fbs_no_store_dc_has(&st, 100));
    assert(!vka_fbs_no_store_dc_has(&st, 101));
    // Deduplicated insert leaves count and cursor unchanged
    vka_fbs_no_store_dc_add(&st, 100);
    assert(st.no_store_dc_n == 1 && st.no_store_dc_next == 1);
    // Fill to 64 entries and wrap around, evicting oldest (100)
    for (uint64_t i = 101; i < 164; i++) vka_fbs_no_store_dc_add(&st, i);
    assert(st.no_store_dc_n == VKA_FBSNAP_NO_SDC_CAP && st.no_store_dc_next == 0);
    assert(vka_fbs_no_store_dc_has(&st, 100));
    assert(vka_fbs_no_store_dc_has(&st, 163));
    vka_fbs_no_store_dc_add(&st, 200);
    assert(st.no_store_dc_n == VKA_FBSNAP_NO_SDC_CAP && st.no_store_dc_next == 1);
    assert(!vka_fbs_no_store_dc_has(&st, 100));
    assert(vka_fbs_no_store_dc_has(&st, 101));
    assert(vka_fbs_no_store_dc_has(&st, 200));
}
static void test_fast_path_and_skipped_restore(void) {
    vka_fbs_state st; vka_fbs_init(&st, 1);
    // Non-feedback draw commits write mask directly without disturbing prev_substituted
    vka_fbs_note_write(&st, 0x3);
    assert(st.pass_wmask == 0x3 && st.pass_rmask == 0 && !st.prev_substituted);
    // Snapshot draw reaches bind_sets() -> bind_ack arms prev_substituted
    assert(vka_fbs_rebind(&st, 1));
    assert(st.prev_substituted == 1);
    // Next draw has no substitution (substituted == 0) but is skipped before bind_sets():
    // bind_ack is NOT called, so restoration stays armed.
    int substituted = 0;
    assert(substituted || st.prev_substituted);
    // Next draw reaches bind_sets(): sees active == 1, invalidates caches, calls bind_ack.
    assert(vka_fbs_rebind(&st, substituted));
    assert(st.prev_substituted == 0);
    // Subsequent steady-state non-feedback draws see active == 0.
    assert(!(substituted || st.prev_substituted));
    vka_fbs_note_write(&st, 0x4);
    assert(st.pass_wmask == 0x7 && !st.prev_substituted);
}
int main(void) {
    test_modes(); test_direct_and_reuse(); test_war(); test_clear_and_chmask();
    test_barrier_and_submission(); test_pass_cache(); test_all(); test_ring_budget_replacement();
    test_rebind(); test_residual_audit();
    test_split_commit_and_off_steady_state(); test_cap_underflow();
    test_pass_sig(); test_no_store_dc_ring(); test_fast_path_and_skipped_restore();
    puts("android fbsnap policy: OK");
    return 0;
}
