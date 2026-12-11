// Minecraft Dungeons II view callbacks (android/mcd2_wide.c): opt-in and build gates, the rect aspect
// (kind 0, divisor adjusted) and its inverse arm (kind 1, dividend scaled) widened in proportion on a
// frame ratio, and the constrained helper's aspect field (kind 2 reciprocal divisor, kind 3 double
// dividend) scaled on a frame aspect, for a wider picture; other ratios and narrower pictures
// untouched. Every case runs in its own process (the shape is read once).
#include "../android/mcd2_wide.c"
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
    strcpy(g_mod[0].build_id, which == 2 ? "0000" : MCD2_MAIN_BUILD);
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
        callbacks[OBS_MCD2_WIDE](r, 1);        // kind 0, divisor register 1 in bits 0-4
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
    memset(r, 0, sizeof r); *(float *)&r[32] = NAN; *(float *)&r[34] = 1080; callbacks[OBS_MCD2_WIDE](r, 1);
    assert(isnan(*(float *)&r[32]) && *(float *)&r[34] == 1080);
    memset(r, 0, sizeof r); *(float *)&r[32] = 1920; *(float *)&r[34] = 1080; callbacks[OBS_MCD2_WIDE](r, 7 << 5 | 1);
    assert(*(float *)&r[34] == 1080);
    memset(r, 0, sizeof r); callbacks[OBS_MCD2_WIDE](r, -1);
}

static void inv_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    float rects[][2] = {{1080, 1920}, {1000, 1600}, {1080, 2560}, {1000, 1000}};   // height/width: 9:16, 0.625, already wider, square
    for (int v = 0; v < 4; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(float *)&r[32] = rects[v][0];        // s0: the dividend (rect height)
        *(float *)&r[34] = rects[v][1];        // s1: the divisor (rect width)
        callbacks[OBS_MCD2_WIDE](r, 1 << 5 | 0);   // kind 1, dividend register 0 in bits 0-4
        float out_num = *(float *)&r[32];
        int widened = on && v < 2;
        if (!widened) { assert(out_num == rects[v][0] && *(float *)&r[34] == rects[v][1]); continue; }
        double out_ratio = (double)rects[v][0] / (double)rects[v][1] * ((16.0 / 9) / A);
        assert(fabs((double)out_num / (double)rects[v][1] - out_ratio) < 1e-6);
        assert(*(float *)&r[34] == rects[v][1]);
    }
}

static void recip_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    float asps[] = {16.0f / 9, 1.6f, 21.0f / 9, 4.0f / 3, 0.0f};   // frame, neighbour, wider, other, unset
    for (int v = 0; v < 5; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(float *)&r[42] = 1.0f;               // s5: the 1.0 dividend
        *(float *)&r[32] = asps[v];            // s0: the aspect field divisor
        callbacks[OBS_MCD2_WIDE](r, 2 << 5 | 0);   // kind 2, divisor register 0 in bits 0-4
        float out_den = *(float *)&r[32];
        int widened = on && v < 2;
        if (!widened) { assert(out_den == asps[v] && *(float *)&r[42] == 1.0f); continue; }
        assert(fabs((double)out_den - (double)asps[v] * (A / (16.0 / 9))) < 1e-6);
        assert(*(float *)&r[42] == 1.0f);
    }
}

static void dbl_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    double asps[] = {16.0 / 9, 1.6, 21.0 / 9, 4.0 / 3, 0.0, NAN};   // frame, neighbour, wider, other, unset, nonsense
    for (int v = 0; v < 6; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(double *)&r[50] = asps[v];           // d9: the aspect field (double in q9's low lane)
        *(double *)&r[32] = 0.57735026;        // d0: tan(half-fov)
        callbacks[OBS_MCD2_WIDE](r, 3 << 5 | 9);   // kind 3, dividend register 9 in bits 0-4
        double out = *(double *)&r[50];
        int widened = on && v < 2;
        if (!widened) { assert(out == asps[v] || (v == 5 && isnan(out))); continue; }
        assert(fabs(out - asps[v] * (A / (16.0 / 9))) < 1e-12);
        assert(*(double *)&r[32] == 0.57735026);
    }
}

int main(void) {
    for (int i = 0; i < 7; i++) {
        pid_t c = fork(); assert(c >= 0);
        if (!c) { cam_case(i); inv_case(i); recip_case(i); dbl_case(i); _exit(0); }
        int st; assert(waitpid(c, &st, 0) == c);
        if (!WIFEXITED(st) || WEXITSTATUS(st)) { fprintf(stderr, "mcd2 wide case %d failed\n", i); return 1; }
    }
    puts("mcd2 wide: 7 shape cases (opt-in, build, 21:9, 13:6, narrower) of all four view divisions passed");
    return 0;
}
