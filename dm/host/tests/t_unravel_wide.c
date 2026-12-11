// Unravel Two camera callback (android/unravel_wide.c): opt-in and build gates, a frame aspect (16:9 or the
// snapped 1.6) widened in proportion for a wider picture at the builder entry (s0) and the stack-camera
// stores (s8), other aspects and narrower pictures untouched. Every case runs in its own process (the shape
// is read once).
#include "../android/unravel_wide.c"
#include <assert.h>
#include <sys/wait.h>
#include <unistd.h>

static module_t test_modules[1];
module_t *g_mod = test_modules;
int g_nmod;
static void (*callbacks[OBS_MAX])(uint64_t *, int);
void gate_obs_set(int id, void (*fn)(uint64_t *, int)) { assert(id > 0 && id < OBS_MAX); callbacks[id] = fn; }

static void setup(int which, double *A, int *on) {   // which: 0 unset, 1 16:9, 2 other build, 3 21:9, 4 13:6 (a 19.5:9 window), 5 4:3, 6 1:1
    g_nmod = 1;
    strcpy(g_mod[0].name, "main");
    strcpy(g_mod[0].build_id, which == 2 ? "0000" : UNR_MAIN_BUILD);
    if (which == 0) unsetenv("DM_VK_PICTURE_ASPECT");
    else setenv("DM_VK_PICTURE_ASPECT", which == 1 ? "16:9" : which == 3 ? "21:9" : which == 4 ? "13:6" : which == 5 ? "4:3" : "1:1", 1);
    *A = which == 3 ? 21.0 / 9 : which == 4 ? 13.0 / 6 : 16.0 / 9;
    *on = which == 3 || which == 4;   // wider than 16:9 only
}

static void cam_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    float views[] = {(float)(16.0 / 9), 1.6f, 2.4f, 1.0f};   // the frame, the snapped neighbour, already wider, another view's own
    for (int kind = 0; kind < 2; kind++) for (int v = 0; v < 4; v++) {
        int reg = kind ? 8 : 0;   // the builder entry and the persistent store carry s0; the stack stores carry s8
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(float *)&r[32 + 2 * reg] = views[v];
        callbacks[OBS_UNR_WIDE](r, kind ? (1 << 5) | reg : reg);
        float out = *(float *)&r[32 + 2 * reg];
        int widened = on && v < 2;
        if (!widened) { assert(out == views[v]); continue; }
        assert(fabs(out - views[v] * A / (16.0 / 9)) < 1e-5);
    }
    // nonsense in the register and an unknown kind: nothing changes, nothing crashes
    uint64_t r[100];
    memset(r, 0, sizeof r); *(float *)&r[32] = NAN; callbacks[OBS_UNR_WIDE](r, 0);
    assert(isnan(*(float *)&r[32]));
    memset(r, 0, sizeof r); *(float *)&r[32] = (float)(16.0 / 9); callbacks[OBS_UNR_WIDE](r, 7 << 5);
    assert(*(float *)&r[32] == (float)(16.0 / 9));
    memset(r, 0, sizeof r); callbacks[OBS_UNR_WIDE](r, -1);
}

int main(void) {
    for (int i = 0; i < 7; i++) {
        pid_t c = fork(); assert(c >= 0);
        if (!c) { cam_case(i); _exit(0); }
        int st; assert(waitpid(c, &st, 0) == c);
        if (!WIFEXITED(st) || WEXITSTATUS(st)) { fprintf(stderr, "unravel wide case %d failed\n", i); return 1; }
    }
    puts("unravel wide: 7 shape cases (opt-in, build, 21:9, 13:6, narrower) of the camera aspect passed");
    return 0;
}
