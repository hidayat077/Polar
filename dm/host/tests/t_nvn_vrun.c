// Unit test for nvn_vrun.h: dynamic sorted virtual-pool run table (>1024 non-contiguous runs, splits,
// coalescing, adjacent unmap, safety ceiling, callbacks, and clean teardown).
#include "../../gfx/nvn/nvn_vrun.h"
#include <assert.h>
#include <stdio.h>

static void check_invariants(const nvn_vrun_tab *t) {
    for (int i = 0; i < t->n; i++) {
        assert(t->run[i].lo < t->run[i].hi);
        if (i > 0) assert(t->run[i - 1].hi < t->run[i].lo);
    }
}

typedef struct { int dels, adds; } cb_cnt;
static void cb_del(void *c, uint64_t lo, uint64_t hi) { (void)lo; (void)hi; ((cb_cnt *)c)->dels++; }
static void cb_add(void *c, uint64_t lo, uint64_t hi) { (void)lo; (void)hi; ((cb_cnt *)c)->adds++; }

int main(void) {
    nvn_vrun_tab t = {0};
    const uint64_t PG = 4096;

    // 1. Insert >1024 (2048) non-contiguous runs in reverse/interleaved order
    const int N = 2048;
    for (int i = N - 1; i >= 0; i--) {
        uint64_t lo = (uint64_t)i * 2 * PG;
        assert(nvn_vrun_set(&t, lo, lo + PG, 1, NVN_VRUN_MAX, NULL, NULL, NULL) == 0);
    }
    assert(t.n == N);
    check_invariants(&t);
    for (int i = 0; i < N; i++) {
        uint64_t lo = (uint64_t)i * 2 * PG;
        assert(nvn_vrun_contains(&t, lo, PG));
        assert(!nvn_vrun_contains(&t, lo + PG, PG));
    }

    // 2. Redundant map & unmap no-ops
    cb_cnt c = {0};
    assert(nvn_vrun_set(&t, 0, PG, 1, NVN_VRUN_MAX, cb_del, cb_add, &c) == 0);
    assert(c.dels == 0 && c.adds == 0 && t.n == N);
    assert(nvn_vrun_set(&t, PG, 2 * PG, 0, NVN_VRUN_MAX, cb_del, cb_add, &c) == 0);
    assert(c.dels == 0 && c.adds == 0 && t.n == N);

    // 3. Adjacent unmap leaves neighbours alone
    assert(nvn_vrun_set(&t, 0, 2 * PG, 1, NVN_VRUN_MAX, NULL, NULL, NULL) == 0); // bridge 0 and 1 -> [0, 3*PG)
    assert(t.n == N - 1 && t.run[0].lo == 0 && t.run[0].hi == 3 * PG);
    check_invariants(&t);
    assert(nvn_vrun_set(&t, 3 * PG, 4 * PG, 0, NVN_VRUN_MAX, NULL, NULL, NULL) == 0); // adjacent to right end
    assert(t.n == N - 1 && t.run[0].hi == 3 * PG);

    // 4. Split a run in two (middle punch-out)
    assert(nvn_vrun_set(&t, PG, 2 * PG, 0, NVN_VRUN_MAX, cb_del, cb_add, &c) == 0);
    assert(t.n == N && c.dels == 1 && c.adds == 2);
    assert(t.run[0].lo == 0 && t.run[0].hi == PG);
    assert(t.run[1].lo == 2 * PG && t.run[1].hi == 3 * PG);
    check_invariants(&t);

    // 5. Coalesce all gaps into one single run
    for (int i = 0; i < N - 1; i++) {
        uint64_t lo = (uint64_t)i * 2 * PG + PG;
        assert(nvn_vrun_set(&t, lo, lo + PG, 1, NVN_VRUN_MAX, NULL, NULL, NULL) == 0);
    }
    assert(t.n == 1 && t.run[0].lo == 0 && t.run[0].hi == (uint64_t)(2 * N - 1) * PG);
    check_invariants(&t);

    // 6. Safety ceiling refuses growth without dropping existing runs
    nvn_vrun_tab s = {0};
    for (int i = 0; i < 4; i++) {
        uint64_t lo = (uint64_t)i * 4 * PG;
        assert(nvn_vrun_set(&s, lo, lo + 3 * PG, 1, 4, NULL, NULL, NULL) == 0);
    }
    assert(s.n == 4);
    assert(nvn_vrun_set(&s, 100 * PG, 101 * PG, 1, 4, NULL, NULL, NULL) == -1);
    assert(s.n == 4); // nothing dropped
    assert(nvn_vrun_set(&s, PG, 2 * PG, 0, 4, NULL, NULL, NULL) == -1); // split would require 5
    assert(s.n == 4 && s.run[0].lo == 0 && s.run[0].hi == 3 * PG);
    check_invariants(&s);
    nvn_vrun_free(&s);
    assert(s.run == NULL && s.n == 0 && s.cap == 0);

    // 7. Unmap spanning multiple runs trims both ends cleanly
    assert(nvn_vrun_set(&t, 0, 10 * PG, 0, NVN_VRUN_MAX, NULL, NULL, NULL) == 0);
    assert(t.n == 1 && t.run[0].lo == 10 * PG);
    assert(nvn_vrun_set(&t, 0, (uint64_t)(2 * N) * PG, 0, NVN_VRUN_MAX, NULL, NULL, NULL) == 0);
    assert(t.n == 0);

    nvn_vrun_free(&t);
    assert(t.run == NULL && t.n == 0 && t.cap == 0);
    printf("t_nvn_vrun: PASS\n");
    return 0;
}
