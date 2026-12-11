// Outlast 2 view callbacks (android/ol2_wide.c): opt-in and build gates, the default arm's frame ratio
// (16:9 or its 1.6 neighbour) widened in proportion by adjusting the aspect fdiv divisor (s1) and the
// constrained arm's 1.0 dividend scaled by 16:9 over the picture's on a frame custom aspect, for a wider
// picture; other ratios and narrower pictures untouched. Every case runs in its own process (the shape
// is read once).
#include "../android/ol2_wide.c"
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
    strcpy(g_mod[0].build_id, which == 2 ? "0000" : OL2_MAIN_BUILD);
    if (which == 0) unsetenv("DM_VK_PICTURE_ASPECT");
    else setenv("DM_VK_PICTURE_ASPECT", which == 1 ? "16:9" : which == 3 ? "21:9" : which == 4 ? "13:6" : which == 5 ? "4:3" : "1:1", 1);
    *A = which == 3 ? 21.0 / 9 : which == 4 ? 13.0 / 6 : 16.0 / 9;
    *on = which == 3 || which == 4;   // wider than 16:9 only
}

static void cam_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    float rects[][2] = {{1920, 1080}, {1600, 1000}, {2560, 1080}, {1000, 1000}};   // 16:9, 1.6, already wider, another view's own
    for (int v = 0; v < 4; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(float *)&r[32] = rects[v][0];        // s0: the dividend (rect width)
        *(float *)&r[32 + 2 * 1] = rects[v][1];   // s1: the divisor (rect height)
        callbacks[OBS_OL2_WIDE](r, 1);        // kind 0, divisor register 1 in bits 0-4
        float out_den = *(float *)&r[32 + 2 * 1];
        double ratio = (double)rects[v][0] / (double)rects[v][1];
        int widened = on && v < 2;
        if (!widened) { assert(out_den == rects[v][1] && *(float *)&r[32] == rects[v][0]); continue; }
        double out_ratio = ratio * (A / (16.0 / 9));
        assert(fabs((double)rects[v][0] / (double)out_den - out_ratio) < 1e-4);
        assert(*(float *)&r[32] == rects[v][0]);
    }
    // nonsense in the registers and an unknown kind: nothing changes, nothing crashes
    uint64_t r[100];
    memset(r, 0, sizeof r); *(float *)&r[32] = NAN; *(float *)&r[34] = 1080; callbacks[OBS_OL2_WIDE](r, 1);
    assert(isnan(*(float *)&r[32]) && *(float *)&r[34] == 1080);
    memset(r, 0, sizeof r); *(float *)&r[32] = 1920; *(float *)&r[34] = 1080; callbacks[OBS_OL2_WIDE](r, 7 << 5 | 1);
    assert(*(float *)&r[34] == 1080);
    memset(r, 0, sizeof r); callbacks[OBS_OL2_WIDE](r, -1);
}

static void constrained_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    float cas[] = {16.0f / 9, 1.6f, 21.0f / 9, 4.0f / 3, 0.0f, NAN};   // frame, neighbour, wider, other, unset, nonsense
    for (int v = 0; v < 6; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(float *)&r[32] = 0.57735026f;        // s0: tan(half-fov)
        *(float *)&r[32 + 2 * 1] = 1.0f;       // s1: the 1.0 dividend
        *(float *)&r[32 + 2 * 10] = cas[v];    // s10: the custom aspect
        callbacks[OBS_OL2_WIDE](r, 1 << 5 | 1);   // kind 1, dividend register 1 in bits 0-4
        float out_num = *(float *)&r[32 + 2 * 1];
        int widened = on && v < 2;
        if (!widened) { assert(out_num == 1.0f); continue; }
        assert(fabs((double)out_num - (16.0 / 9) / A) < 1e-6);
        assert(*(float *)&r[32] == 0.57735026f && *(float *)&r[32 + 2 * 10] == cas[v]);
    }
}

int main(void) {
    for (int i = 0; i < 7; i++) {
        pid_t c = fork(); assert(c >= 0);
        if (!c) { cam_case(i); constrained_case(i); _exit(0); }
        int st; assert(waitpid(c, &st, 0) == c);
        if (!WIFEXITED(st) || WEXITSTATUS(st)) { fprintf(stderr, "ol2 wide case %d failed\n", i); return 1; }
    }
    puts("ol2 wide: 7 shape cases (opt-in, build, 21:9, 13:6, narrower) of both view arms passed");
    return 0;
}
