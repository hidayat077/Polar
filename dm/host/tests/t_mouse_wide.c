// MOUSE P.I. For Hire camera callback (android/mouse_wide.c): opt-in and build gates, the perspective
// arm's aspect division (twice the camera aspect in s1 over an info field in s10) scaled on a frame
// aspect -- or on its reciprocal, read the other way -- for a wider picture; other values and narrower
// pictures untouched. Every case runs in its own process (the shape is read once).
#include "../android/mouse_wide.c"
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
    strcpy(g_mod[0].build_id, which == 2 ? "0000" : MOUSE_MAIN_BUILD);
    if (which == 0) unsetenv("DM_VK_PICTURE_ASPECT");
    else setenv("DM_VK_PICTURE_ASPECT", which == 1 ? "16:9" : which == 3 ? "21:9" : which == 4 ? "13:6" : which == 5 ? "4:3" : "1:1", 1);
    *A = which == 3 ? 21.0 / 9 : which == 4 ? 13.0 / 6 : 16.0 / 9;
    *on = which == 3 || which == 4;   // wider than 16:9 only
}

static void cam_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    // s1 holds twice the aspect value; cases: direct frame, direct neighbour, reciprocal frame,
    // reciprocal neighbour, already wider, another value, unset field divisor, nonsense dividend
    float cases[][3] = {{2 * (16.0f / 9), 2.0f, 1.0f}, {2 * 1.6f, 2.0f, 1.0f}, {2 * (9.0f / 16), 2.0f, -1.0f},
                        {2 * (1.0f / 1.6f), 2.0f, -1.0f}, {2 * (21.0f / 9), 2.0f, 0.0f}, {2 * (4.0f / 3), 2.0f, 0.0f},
                        {2 * (16.0f / 9), NAN, 0.0f}, {NAN, 2.0f, 0.0f}};
    for (int v = 0; v < 8; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(float *)&r[34] = cases[v][0];   // s1: twice the aspect value (the dividend)
        *(float *)&r[52] = cases[v][1];   // s10: the info field (the divisor)
        callbacks[OBS_MOUSE_WIDE](r, 1);  // kind 0, dividend register 1 in bits 0-4
        float out_num = *(float *)&r[34];
        int widened = on && cases[v][2] != 0.0f;
        if (!widened) { assert(out_num == cases[v][0] || isnan(out_num)); continue; }
        double factor = cases[v][2] > 0 ? A / (16.0 / 9) : (16.0 / 9) / A;
        assert(fabs((double)out_num - (double)cases[v][0] * factor) < 1e-5);
        assert(*(float *)&r[52] == cases[v][1]);
    }
    // nonsense in the registers and an unknown kind: nothing changes, nothing crashes
    uint64_t r[100];
    memset(r, 0, sizeof r); *(float *)&r[34] = 2 * (16.0f / 9); *(float *)&r[52] = 2.0f; callbacks[OBS_MOUSE_WIDE](r, 7 << 5 | 1);
    assert(*(float *)&r[34] == 2 * (16.0f / 9));
    memset(r, 0, sizeof r); callbacks[OBS_MOUSE_WIDE](r, -1);
}

int main(void) {
    for (int i = 0; i < 7; i++) {
        pid_t c = fork(); assert(c >= 0);
        if (!c) { cam_case(i); _exit(0); }
        int st; assert(waitpid(c, &st, 0) == c);
        if (!WIFEXITED(st) || WEXITSTATUS(st)) { fprintf(stderr, "mouse wide case %d failed\n", i); return 1; }
    }
    puts("mouse wide: 7 shape cases (opt-in, build, 21:9, 13:6, narrower) plus reciprocal readings passed");
    return 0;
}
