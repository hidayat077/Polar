// Mewgenics logical aspect callbacks (android/mew_wide.c): opt-in and build gates, the height/width
// arm (kind 0, dividend d1 scaled) and the width/height arm (kind 1, divisor d1 adjusted) widened in
// proportion on a frame ratio, the selected window width before SDL_CreateWindow (kind 2) and the
// packed window-size store (kind 3) widened to height * picture on a frame shape, the constructor's
// logical width default (kind 4) widened on the exact default, and the render-scale store (kind 5)
// restored to 1.0 only from the 0.75 perf default, for a wider picture; other ratios and narrower
// pictures untouched. Every case runs in its own process (the shape is read once).
#include "../android/mew_wide.c"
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
    strcpy(g_mod[0].build_id, which == 2 ? "0000" : MEW_MAIN_BUILD);
    if (which == 0) unsetenv("DM_VK_PICTURE_ASPECT");
    else setenv("DM_VK_PICTURE_ASPECT", which == 1 ? "16:9" : which == 3 ? "21:9" : which == 4 ? "13:6" : which == 5 ? "4:3" : "1:1", 1);
    *A = which == 3 ? 21.0 / 9 : which == 4 ? 13.0 / 6 : 16.0 / 9;
    *on = which == 3 || which == 4;   // wider than 16:9 only
}

static void inv_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    double rects[][2] = {{1080, 1920}, {1000, 1600}, {1080, 2560}, {1000, 1000}, {0, 1920}, {NAN, 1920}};   // 9:16, 0.625, already wider, square, unset, nonsense
    for (int v = 0; v < 6; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(double *)&r[34] = rects[v][0];   // d1: the dividend (logical height)
        *(double *)&r[32] = rects[v][1];   // d0: the divisor (logical width)
        callbacks[OBS_MEW_WIDE](r, 1);     // kind 0, dividend register 1 in bits 0-4
        double out_num = *(double *)&r[34];
        int widened = on && v < 2;
        if (!widened) { assert(out_num == rects[v][0] || (v == 5 && isnan(out_num))); continue; }
        double out_ratio = rects[v][0] / rects[v][1] * ((16.0 / 9) / A);
        assert(fabs(out_num / rects[v][1] - out_ratio) < 1e-12);
        assert(*(double *)&r[32] == rects[v][1]);
    }
    // nonsense in the registers and an unknown kind: nothing changes, nothing crashes
    uint64_t r[100];
    memset(r, 0, sizeof r); *(double *)&r[34] = 1080; *(double *)&r[32] = 1920; callbacks[OBS_MEW_WIDE](r, 7 << 5 | 1);
    assert(*(double *)&r[34] == 1080);
    memset(r, 0, sizeof r); callbacks[OBS_MEW_WIDE](r, -1);
}

static void fwd_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    double rects[][2] = {{1920, 1080}, {1600, 1000}, {2560, 1080}, {1000, 1000}, {1920, 0}, {1920, NAN}};   // 16:9, 1.6, already wider, square, unset, nonsense
    for (int v = 0; v < 6; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(double *)&r[32] = rects[v][0];   // d0: the dividend (logical width)
        *(double *)&r[34] = rects[v][1];   // d1: the divisor (logical height)
        callbacks[OBS_MEW_WIDE](r, 1 << 5 | 1);   // kind 1, divisor register 1 in bits 0-4
        double out_den = *(double *)&r[34];
        int widened = on && v < 2;
        if (!widened) { assert(out_den == rects[v][1] || (v == 5 && isnan(out_den))); continue; }
        double out_ratio = rects[v][0] / rects[v][1] * (A / (16.0 / 9));
        assert(fabs(rects[v][0] / out_den - out_ratio) < 1e-9);
        assert(*(double *)&r[32] == rects[v][0]);
    }
}

static void win_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    // {selected width, field height (w8), global height (w9)}: frame, neighbour, global-selected
    // frame, already wider, other, unset field height with no global, nonsense width
    int32_t cases[][3] = {{1920, 1080, 9999}, {1600, 1000, 9999}, {1920, -1, 1080}, {2520, 1080, 1080},
                          {1024, 768, 768}, {1920, -1, 0}, {-1, 1080, 1080}};
    for (int v = 0; v < 7; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        r[1] = (uint32_t)cases[v][0];   // w1: the already-selected width
        r[8] = (uint32_t)cases[v][1];   // w8: the field height candidate
        r[9] = (uint32_t)cases[v][2];   // w9: the global height candidate
        callbacks[OBS_MEW_WIDE](r, 2 << 5 | 1);   // kind 2, width register 1 in bits 0-4
        uint32_t out_w = (uint32_t)r[1];
        uint32_t h = cases[v][1] < 0 ? (uint32_t)cases[v][2] : (uint32_t)cases[v][1];
        int widened = on && v < 3;
        if (!widened) { assert(out_w == (uint32_t)cases[v][0]); continue; }
        double ratio = (double)(uint32_t)cases[v][0] / (double)h;
        uint32_t want = (uint32_t)((double)h * ratio * (A / (16.0 / 9)) + 0.5);
        assert(out_w == want);
    }
}

static void store_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    uint32_t sizes[][2] = {{1920, 1080}, {1600, 1000}, {2520, 1080}, {1024, 768}, {0, 1080}, {1920, 0}};
    for (int v = 0; v < 6; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        r[8] = (uint64_t)sizes[v][0] | ((uint64_t)sizes[v][1] << 32);   // x8: the packed window size
        callbacks[OBS_MEW_WIDE](r, 3 << 5 | 8);   // kind 3, packed register 8 in bits 0-4
        uint64_t out = r[8];
        int widened = on && v < 2;
        if (!widened) { assert(out == ((uint64_t)sizes[v][0] | ((uint64_t)sizes[v][1] << 32))); continue; }
        double ratio = (double)sizes[v][0] / (double)sizes[v][1];
        uint32_t want = (uint32_t)((double)sizes[v][1] * ratio * (A / (16.0 / 9)) + 0.5);
        assert((uint32_t)out == want && (uint32_t)(out >> 32) == sizes[v][1]);
    }
}

static void lwidth_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    double vals[] = {1280.0, 1920.0, 720.0, 0.0, NAN};   // the shipped default, another width, the height's value, unset, nonsense
    for (int v = 0; v < 5; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        *(double *)&r[8] = vals[v];   // x8: the logical width default as a double (GP register bits)
        callbacks[OBS_MEW_WIDE](r, 4 << 5 | 8);   // kind 4, register 8 in bits 0-4
        double out = *(double *)&r[8];
        int widened = on && v == 0;
        if (!widened) { assert(out == vals[v] || (v == 4 && isnan(out))); continue; }
        assert(fabs(out - 1280.0 * (A / (16.0 / 9))) < 1e-9);
    }
}

static void scale_case(int which) {
    double A; int on;
    setup(which, &A, &on);
    double vals[] = {0.75, 0.5, 0.6875, 1.0, 0.0, NAN};   // perf default, explicit choices, already full, unset, nonsense
    for (int v = 0; v < 6; v++) {
        uint64_t r[100];
        memset(r, 0, sizeof r);
        memcpy(&r[8], &vals[v], 8);   // x8: the render scale as a double's bits
        callbacks[OBS_MEW_WIDE](r, 5 << 5 | 8);   // kind 5, register 8 in bits 0-4
        double out;
        memcpy(&out, &r[8], 8);
        if (on && v == 0) assert(out == 1.0);
        else assert(out == vals[v] || (v == 5 && isnan(out)));
    }
}

int main(void) {
    for (int i = 0; i < 7; i++) {
        pid_t c = fork(); assert(c >= 0);
        if (!c) { inv_case(i); fwd_case(i); win_case(i); store_case(i); lwidth_case(i); scale_case(i); _exit(0); }
        int st; assert(waitpid(c, &st, 0) == c);
        if (!WIFEXITED(st) || WEXITSTATUS(st)) { fprintf(stderr, "mew wide case %d failed\n", i); return 1; }
    }
    puts("mew wide: 7 shape cases (opt-in, build, 21:9, 13:6, narrower) of all six sites passed");
    return 0;
}
