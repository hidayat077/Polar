// Runtime one-shot deduplicated graphics audit for NVN -> Vulkan (Milestone 3: DM_VK_AUDIT=1).
// Zero memory is allocated while DM_VK_AUDIT is off; the 32 KiB hash table is created lazily on
// the first audit hit. Every unique (cat, key, binding, fmt_a, fmt_b) is logged at most once.
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_audit.h"
#include <stdarg.h>
#include <stdlib.h>

static _Atomic(_Atomic uint64_t *) g_slots;
static pthread_mutex_t g_alloc_mu = PTHREAD_MUTEX_INITIALIZER;

static _Atomic uint64_t *ensure_slots(void) {
    _Atomic uint64_t *p = atomic_load_explicit(&g_slots, memory_order_acquire);
    if (p) return p;
    pthread_mutex_lock(&g_alloc_mu);
    p = atomic_load_explicit(&g_slots, memory_order_relaxed);
    if (!p) {
        p = (_Atomic uint64_t *)calloc(VKA_AUDIT_SLOTS, sizeof *p);
        if (p) atomic_store_explicit(&g_slots, p, memory_order_release);
    }
    pthread_mutex_unlock(&g_alloc_mu);
    return p;
}

void vka_audit_log(int cat, uint64_t key, uint32_t binding, uint32_t fmt_a, uint32_t fmt_b, const char *fmt, ...) {
    if (!VKA_ENV("DM_VK_AUDIT", 0)) return;
    _Atomic uint64_t *slots = ensure_slots();
    if (!slots) return;
    uint64_t sig = vka_audit_sig(cat, key, binding, fmt_a, fmt_b);
    if (!vka_audit_insert(slots, VKA_AUDIT_SLOTS, sig)) return;

    char msg[512];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(msg, sizeof msg, fmt, ap);
    va_end(ap);
    VLOG("audit [%s]: %s", vka_audit_cat_name(cat), msg);
}
#endif
