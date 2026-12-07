// Unreal console variables found by their registered names: the texture streaming pool (ue_texture_pool / DM_UE_TEXTURE_POOL) and general UE4/UE5 renderer performance overrides
// (DM_UE_PERF=1|2 presets and DM_UE_CVARS="name=val,...").
// The rewriter finds each TAutoConsoleVariable the host may write in main (dm/tools/ue_cvar.py: its static constructor's registration, in any Unreal 4 / 5 build) and names it in main's
// fixups (UE_CVAR:<name>); the object holds at +0x10 the pointer to the variable's value, the game thread's copy, then the render thread's. Called on every present (hle_nvn.c)
#include "hle.h"
#include <math.h>

static int rd(uint64_t a, void *out, size_t n) { return a >= 0x1000 && !plat_mem_read(a, out, n); }

// main's offset of the TAutoConsoleVariable registered under `name`, 0 if the rewriter found none (not an Unreal main, not one of ue_cvar.py's NAMES, or registered at two objects)
uint64_t dm_ue_cvar(const char *name) {
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main"))
        for (int k = 0; k < g_mod[i].n_ue_cvar; k++) if (!strcmp(g_mod[i].ue_cvar[k].name, name)) return g_mod[i].ue_cvar[k].off;
    return 0;
}

static uint8_t *main_base(void) {
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main")) return g_mod[i].base;
    return NULL;
}

// General UE4/UE5 direct-renderer CVar overrides: DM_UE_PERF=1 (balanced / less heat) or =2 (performance), plus DM_UE_CVARS="name=val,..." (overrides preset or works standalone).
enum { UE_I32 = 0, UE_F32 = 1 };
typedef struct { const char *name; uint8_t kind; float lo, hi; } ue_spec_t;
static const ue_spec_t k_ue_specs[] = {
    { "r.ScreenPercentage",                 UE_F32, 25.0f,  200.0f },
    { "r.DynamicRes.OperationMode",         UE_I32,  0.0f,    2.0f },
    { "r.DynamicRes.MinScreenPercentage",   UE_F32, 25.0f,  200.0f },
    { "r.DynamicRes.MaxScreenPercentage",   UE_F32, 25.0f,  200.0f },
    { "r.ShadowQuality",                    UE_I32,  0.0f,    5.0f },
    { "r.Shadow.MaxResolution",             UE_I32, 64.0f, 4096.0f },
    { "r.Shadow.CSM.MaxCascades",           UE_I32,  0.0f,    8.0f },
    { "r.Shadow.DistanceScale",             UE_F32,  0.0f,    4.0f },
    { "r.AmbientOcclusionLevels",           UE_I32,  0.0f,    3.0f },
    { "r.BloomQuality",                     UE_I32,  0.0f,    5.0f },
    { "r.DepthOfFieldQuality",              UE_I32,  0.0f,    4.0f },
    { "r.MotionBlurQuality",                UE_I32,  0.0f,    4.0f },
    { "r.AntiAliasingMethod",               UE_I32,  0.0f,    4.0f },
    { "r.Fog",                              UE_I32,  0.0f,    1.0f },
    { "r.ViewDistanceScale",                UE_F32,  0.1f,    4.0f },
    { "foliage.LODDistanceScale",           UE_F32,  0.1f,    4.0f },
    { "r.StaticMeshLODDistanceScale",       UE_F32,  0.1f,    4.0f },
};
enum { UE_NSPEC = (int)(sizeof k_ue_specs / sizeof *k_ue_specs) };

typedef struct {
    const ue_spec_t *spec;
    uint64_t obj_off;
    int32_t ival;
    float fval;
    int nlog;
    int active;
} ue_ov_t;

static ue_ov_t g_ue_ov[UE_NSPEC];

static int ue_spec_idx(const char *name) {
    for (int i = 0; i < UE_NSPEC; i++) if (!strcmp(k_ue_specs[i].name, name)) return i;
    return -1;
}

static void ue_ov_set(const char *name, double raw, const char *src) {
    int i = ue_spec_idx(name);
    if (i < 0) { LOG("[RED] main: unknown Unreal CVar %s in %s", name, src); return; }
    const ue_spec_t *sp = &k_ue_specs[i];
    if (!(raw == raw) || raw < (double)sp->lo || raw > (double)sp->hi) {
        LOG("[RED] main: Unreal %s=%.3g out of range [%.3g, %.3g] (%s)", name, raw, sp->lo, sp->hi, src);
        return;
    }
    g_ue_ov[i].spec = sp;
    if (sp->kind == UE_I32) g_ue_ov[i].ival = (int32_t)llround(raw);
    else g_ue_ov[i].fval = (float)raw;
    g_ue_ov[i].active = 1;
}

static void ue_ov_init(void) {
    const char *pe = getenv("DM_UE_PERF");
    int perf = pe && *pe ? atoi(pe) : 0;
    if (perf == 1) {
        ue_ov_set("r.DynamicRes.OperationMode", 0, "DM_UE_PERF=1");
        ue_ov_set("r.ScreenPercentage", 75, "DM_UE_PERF=1");
        ue_ov_set("r.ShadowQuality", 2, "DM_UE_PERF=1");
        ue_ov_set("r.Shadow.MaxResolution", 512, "DM_UE_PERF=1");
        ue_ov_set("r.Shadow.CSM.MaxCascades", 2, "DM_UE_PERF=1");
        ue_ov_set("r.AmbientOcclusionLevels", 0, "DM_UE_PERF=1");
        ue_ov_set("r.DepthOfFieldQuality", 0, "DM_UE_PERF=1");
        ue_ov_set("r.MotionBlurQuality", 0, "DM_UE_PERF=1");
    } else if (perf >= 2) {
        ue_ov_set("r.DynamicRes.OperationMode", 0, "DM_UE_PERF=2");
        ue_ov_set("r.ScreenPercentage", 65, "DM_UE_PERF=2");
        ue_ov_set("r.ShadowQuality", 1, "DM_UE_PERF=2");
        ue_ov_set("r.Shadow.MaxResolution", 256, "DM_UE_PERF=2");
        ue_ov_set("r.Shadow.CSM.MaxCascades", 1, "DM_UE_PERF=2");
        ue_ov_set("r.Shadow.DistanceScale", 0.5, "DM_UE_PERF=2");
        ue_ov_set("r.AmbientOcclusionLevels", 0, "DM_UE_PERF=2");
        ue_ov_set("r.BloomQuality", 0, "DM_UE_PERF=2");
        ue_ov_set("r.DepthOfFieldQuality", 0, "DM_UE_PERF=2");
        ue_ov_set("r.MotionBlurQuality", 0, "DM_UE_PERF=2");
        ue_ov_set("r.AntiAliasingMethod", 1, "DM_UE_PERF=2");
        ue_ov_set("r.ViewDistanceScale", 0.6, "DM_UE_PERF=2");
        ue_ov_set("foliage.LODDistanceScale", 0.5, "DM_UE_PERF=2");
    }
    const char *ce = getenv("DM_UE_CVARS");
    if (ce && *ce) {
        const char *p = ce;
        while (*p) {
            while (*p == ' ' || *p == ',' || *p == ';') p++;
            if (!*p) break;
            const char *eq = strchr(p, '=');
            const char *sep = p;
            while (*sep && *sep != ',' && *sep != ';') sep++;
            if (eq && eq < sep) {
                char nm[48]; size_t nl = (size_t)(eq - p);
                while (nl && p[nl - 1] == ' ') nl--;
                if (nl > 0 && nl < sizeof nm) {
                    memcpy(nm, p, nl); nm[nl] = 0;
                    char *end = NULL; double v = strtod(eq + 1, &end);
                    if (end && end > eq + 1) ue_ov_set(nm, v, "DM_UE_CVARS");
                }
            }
            p = *sep ? sep + 1 : sep;
        }
    }
    int nfound = 0, nmiss = 0;
    for (int i = 0; i < UE_NSPEC; i++) {
        if (!g_ue_ov[i].active) continue;
        g_ue_ov[i].obj_off = dm_ue_cvar(g_ue_ov[i].spec->name);
        if (g_ue_ov[i].obj_off) nfound++;
        else { g_ue_ov[i].active = 0; nmiss++; }
    }
    if (nfound || nmiss) LOG("main: Unreal CVar overrides active: %d applied, %d not in main.fixups (DM_UE_PERF=%d%s%s)", nfound, nmiss, perf, ce && *ce ? ", DM_UE_CVARS=" : "", ce && *ce ? ce : "");
}

static void ue_ov_tick(uint8_t *base) {
    for (int i = 0; i < UE_NSPEC; i++) {
        ue_ov_t *o = &g_ue_ov[i];
        if (!o->active) continue;
        uint64_t val = 0;
        if (!rd((uint64_t)(uintptr_t)(base + o->obj_off + 0x10), &val, sizeof val) || !val) continue;
        for (int c = 0; c < 2; c++) {
            uint32_t *p = (uint32_t *)(uintptr_t)(val + 4 * (uint64_t)c);
            uint32_t cur_bits = 0, want_bits = 0;
            if (!rd((uint64_t)(uintptr_t)p, &cur_bits, sizeof cur_bits)) continue;
            if (o->spec->kind == UE_I32) memcpy(&want_bits, &o->ival, 4);
            else memcpy(&want_bits, &o->fval, 4);
            if (cur_bits == want_bits) continue;
            dm_guest_write_prepare(p, sizeof *p);
            __atomic_store_n(p, want_bits, __ATOMIC_RELAXED);
            if (o->nlog < 4) {
                o->nlog++;
                if (o->spec->kind == UE_I32) {
                    int32_t cur_i; memcpy(&cur_i, &cur_bits, 4);
                    LOG("main: Unreal %s (%s thread) %d → %d", o->spec->name, c ? "render" : "game", cur_i, o->ival);
                } else {
                    float cur_f; memcpy(&cur_f, &cur_bits, 4);
                    LOG("main: Unreal %s (%s thread) %.2f → %.2f", o->spec->name, c ? "render" : "game", cur_f, o->fval);
                }
            }
        }
    }
}

// ue_texture_pool: r.Streaming.PoolSize, the megabytes Unreal's texture streamer keeps resident; past it the streamer drops the top mips of the textures in view. The game's
// device profile sets it (DRAGON QUEST VII Reimagined: 200 on the Switch, 1000 on Windows) and the streaming manager reads it again whenever it changes. The host raises a smaller
// value the game sets to the target, whenever the game sets it back; a larger one, or -1 (no pool size: the engine sizes its pool otherwise), stays. The profile key applies on the
// Mac; on iOS only DM_UE_TEXTURE_POOL turns it on (Documents/env.txt), until an iPhone run shows the memory fits. DM_UE_TEXTURE_POOL=0 leaves the game's value
void dm_ue_cvar_tick(void) {
    static int state = -1, ov_init, target, nlog; static uint64_t obj_off; static const char *src;
    if (!ov_init) { ov_init = 1; ue_ov_init(); }
    uint8_t *base = main_base();
    if (base) ue_ov_tick(base);
    if (!state) return;
    if (state < 0) {
        state = 0;
        const char *e = getenv("DM_UE_TEXTURE_POOL");
        target = e ? atoi(e) : PLAT_IOS ? 0 : DM_GAME_UE_TEXTURE_POOL; src = e ? "DM_UE_TEXTURE_POOL" : "game profile ue_texture_pool";
        if (target <= 0) { if (DM_GAME_UE_TEXTURE_POOL) LOG("main: Unreal r.Streaming.PoolSize left as the game sets it (%s)", e ? src : "iOS without DM_UE_TEXTURE_POOL"); return; }
        obj_off = dm_ue_cvar("r.Streaming.PoolSize");
        if (!obj_off) { LOG("[RED] main: Unreal r.Streaming.PoolSize not found in main by the rewriter (ue_cvar.py; %s %d MB not applied)", src, target); return; }
        LOG("main: Unreal r.Streaming.PoolSize at main+%#llx, raised to %d MB (%s)", (unsigned long long)obj_off, target, src);
        state = 1;
    }
    uint64_t val;
    if (!base || !rd((uint64_t)(uintptr_t)(base + obj_off + 0x10), &val, sizeof val) || !val) return;   // not created yet
    for (int c = 0; c < 2; c++) {
        int32_t cur, *p = (int32_t *)(uintptr_t)(val + 4 * (uint64_t)c);
        if (!rd((uint64_t)(uintptr_t)p, &cur, sizeof cur) || cur <= 0 || cur >= target) continue;
        dm_guest_write_prepare(p, sizeof *p); __atomic_store_n(p, target, __ATOMIC_RELAXED);
        if (nlog < 8) { nlog++; LOG("main: Unreal r.Streaming.PoolSize (%s thread) %d → %d MB (%s)", c ? "render" : "game", cur, target, src); }
    }
}
