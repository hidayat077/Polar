/* Polar: libdmsh_spv, native C accelerator for hot SPIR-V passes in dm/gfx/tools/vk_android_spv.py.
 * Loaded optionally via ctypes (DMSH_SPV_LIB, or libdmsh_spv.so on Android where the APK bundles it).
 * Python fallback stays intact for environments without the shared library.
 *
 * Output is byte-identical to vk_android_spv.py's promote_locals() / _promote() and releases the GIL
 * under ctypes so even single-interpreter or thermal-limited runs stay fast on ARM64.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if !defined(__BYTE_ORDER__) || __BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__
#error "libdmsh_spv reads SPIR-V words in host byte order: little-endian only (arm64, x86-64)"
#endif

#define SPV_MAGIC 0x07230203u
#define SPV_MAX_BOUND (16u * 1024u * 1024u) /* cap bitmap memory for 8 GB devices */
#define SPV_MAX_FAST_BOUND (2u * 1024u * 1024u) /* keep per-pass scratch compact on 8 GB devices */

/* Conservative bitmask returned by spv_prepass(): if a bit is 0, the matching Python pass is guaranteed to be a no-op. */
enum {
    SPV_NEED_LOWER_IMG_OFF   = 1u << 0,
    SPV_NEED_SIMPLIFY_HELPER = 1u << 1,
    SPV_NEED_SCALE_IDENTITY  = 1u << 2,
    SPV_NEED_LOOP_POOL       = 1u << 3,
    SPV_NEED_BUFFER_TEX      = 1u << 4,
    SPV_NEED_QUERY_IMG_LOAD  = 1u << 5,
    SPV_NEED_NONUNIFORM      = 1u << 6,
    SPV_NEED_FORMATLESS_CAPS = 1u << 7,
    SPV_NEED_TXQ_EXTRA       = 1u << 8,
    SPV_NEED_SAFE_RSQ        = 1u << 9,
    SPV_NEED_PROMOTE         = 1u << 10,
    SPV_NEED_CACHE_RAW_LOAD  = 1u << 11,
    SPV_NEED_HMMA            = 1u << 12,
    SPV_NEED_PRIVATE_VP      = 1u << 13,
    SPV_NEED_PROMOTED_IN_C   = 1u << 30
};

enum {
    OP_NAME = 5,
    OP_EXTENSION = 10,
    OP_EXT_INST_IMPORT = 11,
    OP_EXT_INST = 12,
    OP_ENTRY_POINT = 15,
    OP_EXECUTION_MODE = 16,
    OP_CAPABILITY = 17,
    OP_TYPE_INT = 21,
    OP_TYPE_FLOAT = 22,
    OP_TYPE_VECTOR = 23,
    OP_TYPE_IMAGE = 25,
    OP_TYPE_SAMPLER = 26,
    OP_TYPE_SAMPLED_IMAGE = 27,
    OP_TYPE_ARRAY = 28,
    OP_TYPE_RUNTIME_ARRAY = 29,
    OP_TYPE_POINTER = 32,
    OP_CONSTANT = 43,
    OP_FUNCTION = 54,
    OP_FUNCTION_PARAMETER = 55,
    OP_FUNCTION_END = 56,
    OP_VARIABLE = 59,
    OP_LOAD = 61,
    OP_STORE = 62,
    OP_COPY_MEMORY = 63,
    OP_COPY_MEMORY_SIZED = 64,
    OP_ACCESS_CHAIN = 65,
    OP_IN_BOUNDS_ACCESS_CHAIN = 66,
    OP_DECORATE = 71,
    OP_MEMBER_DECORATE = 72,
    OP_VECTOR_SHUFFLE = 79,
    OP_COMPOSITE_EXTRACT = 81,
    OP_COMPOSITE_INSERT = 82,
    OP_COPY_OBJECT = 83,
    OP_IMAGE_SAMPLE_IMPL = 87,
    OP_IMAGE_SAMPLE_EXPL = 88,
    OP_IMAGE_SAMPLE_DREF_IMPL = 89,
    OP_IMAGE_SAMPLE_DREF_EXPL = 90,
    OP_IMAGE_FETCH = 95,
    OP_IMAGE_WRITE = 99,
    OP_IMAGE = 100,
    OP_IMAGE_QUERY_SIZE_LOD = 103,
    OP_IMAGE_QUERY_SIZE = 104,
    OP_CONVERT_U_TO_PTR = 120,
    OP_BITCAST = 124,
    OP_EMIT_VERTEX = 218,
    OP_END_PRIMITIVE = 219,
    OP_EMIT_STREAM_VERTEX = 220,
    OP_END_STREAM_PRIMITIVE = 221,
    OP_CONTROL_BARRIER = 224,
    OP_MEMORY_BARRIER = 225,
    OP_ATOMIC_STORE = 228,
    OP_LOOP_MERGE = 246,
    OP_SELECTION_MERGE = 247,
    OP_LABEL = 248,
    OP_BRANCH = 249,
    OP_BRANCH_CONDITIONAL = 250,
    OP_SWITCH = 251,
    OP_KILL = 252,
    OP_RETURN = 253,
    OP_RETURN_VALUE = 254,
    OP_EMIT_MESH_TASKS_EXT = 5294,
    OP_SET_MESH_OUTPUTS_EXT = 5295,
    OP_BEGIN_INTERLOCK_EXT = 5364,
    OP_END_INTERLOCK_EXT = 5365,
    SC_UNIFORM_CONSTANT = 0,
    SC_INPUT = 1,
    SC_UNIFORM = 2,
    SC_FUNCTION = 7,
    DEC_BUILTIN = 11,
    DEC_LOCATION = 30,
    DIM_BUFFER = 5,
    CAP_FLOAT64 = 10,
    BUILTIN_VIEWPORT_INDEX = 10,
    BUILTIN_VIEWPORT_MASK_NV = 5253,
    GLSL_INVERSE_SQRT = 32,
    GLSL_FMIN = 37,
    GLSL_FMAX = 40,
    GLSL_FCLAMP = 43,
    GLSL_NMIN = 79,
    GLSL_NMAX = 80,
    GLSL_NCLAMP = 81
};

typedef struct {
    uint32_t off;
    uint32_t len;
} InsSpan;

typedef struct {
    uint32_t start;
    uint32_t end;
} FnSpan;

typedef struct {
    uint32_t blk;
    uint32_t idx;
    uint32_t res;
    int32_t next;
} LoadNode;

typedef struct {
    uint32_t from;
    uint32_t to;
} Edge;

typedef struct {
    uint32_t *data;
    size_t len;
    size_t cap;
} U32Vec;

static int is_no_result_op(uint32_t op)
{
    switch (op) {
        case OP_STORE:
        case OP_CONTROL_BARRIER:
        case OP_MEMORY_BARRIER:
        case OP_RETURN:
        case OP_RETURN_VALUE:
        case OP_LOOP_MERGE:
        case OP_SELECTION_MERGE:
        case OP_BRANCH:
        case OP_BRANCH_CONDITIONAL:
        case OP_SWITCH:
        case OP_KILL:
        case OP_FUNCTION_END:
        case OP_COPY_MEMORY:
        case OP_COPY_MEMORY_SIZED:
        case OP_IMAGE_WRITE:
        case OP_EMIT_VERTEX:
        case OP_END_PRIMITIVE:
        case OP_EMIT_STREAM_VERTEX:
        case OP_END_STREAM_PRIMITIVE:
        case OP_ATOMIC_STORE:
        case OP_EMIT_MESH_TASKS_EXT:
        case OP_SET_MESH_OUTPUTS_EXT:
            return 1;
        default:
            return 0;
    }
}

static void remap_operands(uint32_t *x, uint32_t len, const uint8_t *has_remap, const uint32_t *remap_to, uint32_t bound)
{
    uint32_t op = x[0] & 0xffffu;
    uint32_t i;
    if (op == OP_EXT_INST) {
        for (i = 5; i < len; i++) {
            uint32_t w = x[i];
            if (w < bound && has_remap[w]) x[i] = remap_to[w];
        }
    } else if (op == OP_COMPOSITE_EXTRACT) {
        if (len > 3) {
            uint32_t w = x[3];
            if (w < bound && has_remap[w]) x[3] = remap_to[w];
        }
    } else if (op == OP_COMPOSITE_INSERT || op == OP_VECTOR_SHUFFLE) {
        if (len > 3) {
            uint32_t w = x[3];
            if (w < bound && has_remap[w]) x[3] = remap_to[w];
        }
        if (len > 4) {
            uint32_t w = x[4];
            if (w < bound && has_remap[w]) x[4] = remap_to[w];
        }
    } else if (op == OP_LOOP_MERGE || op == OP_SELECTION_MERGE) {
        /* nothing */
    } else if (op == OP_SWITCH) {
        if (len > 1) {
            uint32_t w = x[1];
            if (w < bound && has_remap[w]) x[1] = remap_to[w];
        }
    } else if (is_no_result_op(op)) {
        for (i = 1; i < len; i++) {
            uint32_t w = x[i];
            if (w < bound && has_remap[w]) x[i] = remap_to[w];
        }
    } else {
        for (i = 3; i < len; i++) {
            uint32_t w = x[i];
            if (w < bound && has_remap[w]) x[i] = remap_to[w];
        }
    }
}

static int u32vec_push(U32Vec *v, uint32_t val)
{
    if (v->len == v->cap) {
        size_t ncap = v->cap ? v->cap * 2 : 64;
        uint32_t *nd = (uint32_t *)realloc(v->data, ncap * sizeof(uint32_t));
        if (!nd) return -1;
        v->data = nd;
        v->cap = ncap;
    }
    v->data[v->len++] = val;
    return 0;
}

typedef struct {
    int ok;
    uint32_t nblks;
    int32_t *blk_to_num; /* indexed by dense blk id [0..nblks-1], -1 if unreachable from roots */
    uint32_t *pre;
    uint32_t *out;
} DomInfo;

static void dom_free(DomInfo *d)
{
    free(d->blk_to_num);
    free(d->pre);
    free(d->out);
    memset(d, 0, sizeof(*d));
}

static int dom_dominates(const DomInfo *d, uint32_t a_blk, uint32_t b_blk)
{
    if (d->nblks <= 1) return 1;
    int32_t nb = d->blk_to_num[b_blk];
    if (nb < 0) return 1; /* no root reaches b: every block dominates it */
    int32_t na = d->blk_to_num[a_blk];
    if (na < 0) return 0;
    return d->pre[na] <= d->pre[nb] && d->out[nb] <= d->out[na];
}

/* Exact Cooper-Harvey-Kennedy dominator tree matching vk_android_spv.py _dominance(). */
static int build_dominance(DomInfo *d, uint32_t nblks, const Edge *edges, size_t nedges)
{
    memset(d, 0, sizeof(*d));
    d->nblks = nblks;
    if (nblks <= 1) {
        d->ok = 1;
        return 0;
    }

    uint32_t *pred_cnt = (uint32_t *)calloc(nblks, sizeof(uint32_t));
    uint32_t *succ_cnt = (uint32_t *)calloc(nblks, sizeof(uint32_t));
    uint32_t *pred_off = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *succ_off = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *preds = nedges ? (uint32_t *)malloc(nedges * sizeof(uint32_t)) : NULL;
    uint32_t *succs = nedges ? (uint32_t *)malloc(nedges * sizeof(uint32_t)) : NULL;
    uint32_t *cur = (uint32_t *)calloc(nblks, sizeof(uint32_t));
    uint8_t *seen = (uint8_t *)calloc(nblks, 1);
    uint32_t *stack_node = (uint32_t *)malloc((size_t)(nblks + 2) * 2 * sizeof(uint32_t));
    uint8_t *stack_done = (uint8_t *)malloc((size_t)(nblks + 2) * 2);
    uint32_t *post = (uint32_t *)malloc((size_t)nblks * sizeof(uint32_t));
    int32_t *blk_to_num = (int32_t *)malloc((size_t)nblks * sizeof(int32_t));
    uint32_t top = nblks;
    int32_t *num_idom = (int32_t *)malloc((size_t)(nblks + 1) * sizeof(int32_t));
    uint32_t *kid_cnt = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *kid_off = (uint32_t *)calloc(nblks + 2, sizeof(uint32_t));
    uint32_t *kids = (uint32_t *)malloc((size_t)(nblks + 1) * sizeof(uint32_t));
    uint32_t *pre = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *out = (uint32_t *)calloc(nblks + 1, sizeof(uint32_t));
    uint32_t *roots = (uint32_t *)malloc((size_t)nblks * sizeof(uint32_t));
    uint32_t *order = (uint32_t *)malloc((size_t)nblks * sizeof(uint32_t));
    int rc = -1;

    if (!pred_cnt || !succ_cnt || !pred_off || !succ_off || (nedges && (!preds || !succs)) ||
        !cur || !seen || !stack_node || !stack_done || !post || !blk_to_num ||
        !num_idom || !kid_cnt || !kid_off || !kids || !pre || !out || !roots || !order) {
        goto cleanup;
    }

    for (size_t i = 0; i < nedges; i++) {
        succ_cnt[edges[i].from]++;
        pred_cnt[edges[i].to]++;
    }
    for (uint32_t b = 0; b < nblks; b++) {
        pred_off[b + 1] = pred_off[b] + pred_cnt[b];
        succ_off[b + 1] = succ_off[b] + succ_cnt[b];
    }
    memcpy(cur, pred_off, nblks * sizeof(uint32_t));
    for (size_t i = 0; i < nedges; i++) preds[cur[edges[i].to]++] = edges[i].from;
    memcpy(cur, succ_off, nblks * sizeof(uint32_t));
    for (size_t i = 0; i < nedges; i++) succs[cur[edges[i].from]++] = edges[i].to;

    /* roots = [0] + [b for b in 1..nblks-1 if pred_cnt[b] == 0] */
    uint32_t nroots = 0;
    roots[nroots++] = 0;
    for (uint32_t b = 1; b < nblks; b++) {
        if (pred_cnt[b] == 0) roots[nroots++] = b;
    }

    /* Post-order DFS from roots (matching Python stack order) */
    uint32_t sp = 0, post_len = 0;
    for (uint32_t ri = 0; ri < nroots; ri++) {
        uint32_t r = roots[ri];
        if (seen[r]) continue;
        seen[r] = 1;
        stack_node[sp] = r;
        stack_done[sp] = 0;
        sp++;
        while (sp > 0) {
            sp--;
            uint32_t b = stack_node[sp];
            uint8_t done = stack_done[sp];
            if (done) {
                post[post_len++] = b;
                continue;
            }
            stack_node[sp] = b;
            stack_done[sp] = 1;
            sp++;
            for (uint32_t j = succ_off[b]; j < succ_off[b + 1]; j++) {
                uint32_t s = succs[j];
                if (!seen[s]) {
                    seen[s] = 1;
                    stack_node[sp] = s;
                    stack_done[sp] = 0;
                    sp++;
                }
            }
        }
    }

    for (uint32_t b = 0; b < nblks; b++) blk_to_num[b] = -1;
    uint32_t n_order = 0;
    for (uint32_t i = 0; i < post_len; i++) {
        uint32_t b = post[i];
        blk_to_num[b] = (int32_t)i;
    }
    for (uint32_t i = 0; i < post_len; i++) {
        uint32_t b = post[post_len - 1 - i];
        if (b != 0 && pred_cnt[b] > 0) order[n_order++] = b;
    }

    for (uint32_t i = 0; i <= nblks; i++) num_idom[i] = -1;
    num_idom[top] = (int32_t)top;
    for (uint32_t ri = 0; ri < nroots; ri++) {
        int32_t rn = blk_to_num[roots[ri]];
        if (rn >= 0) num_idom[rn] = (int32_t)top;
    }

    int chg = 1;
    while (chg) {
        chg = 0;
        for (uint32_t oi = 0; oi < n_order; oi++) {
            uint32_t b = order[oi];
            uint32_t nb = (uint32_t)blk_to_num[b];
            int32_t nw = -1;
            for (uint32_t j = pred_off[b]; j < pred_off[b + 1]; j++) {
                int32_t np = blk_to_num[preds[j]];
                if (np < 0 || num_idom[np] < 0) continue;
                if (nw < 0) {
                    nw = np;
                } else {
                    uint32_t a = (uint32_t)nw, c = (uint32_t)np;
                    while (a != c) {
                        while (a < c) a = (uint32_t)num_idom[a];
                        while (c < a) c = (uint32_t)num_idom[c];
                    }
                    nw = (int32_t)a;
                }
            }
            if (nw >= 0 && num_idom[nb] != nw) {
                num_idom[nb] = nw;
                chg = 1;
            }
        }
    }

    /* Build children of dominator tree */
    for (uint32_t i = 0; i < nblks; i++) {
        if (num_idom[i] >= 0) kid_cnt[(uint32_t)num_idom[i]]++;
    }
    for (uint32_t i = 0; i <= nblks; i++) kid_off[i + 1] = kid_off[i] + kid_cnt[i];
    memcpy(cur, kid_off, nblks * sizeof(uint32_t));
    uint32_t cur_top = kid_off[top];
    for (uint32_t i = 0; i < nblks; i++) {
        if (num_idom[i] >= 0) {
            uint32_t p = (uint32_t)num_idom[i];
            if (p == top) kids[cur_top++] = i;
            else kids[cur[p]++] = i;
        }
    }

    /* Iterative DFS entry/exit times */
    sp = 0;
    uint32_t t = 0;
    stack_node[sp] = top;
    stack_done[sp] = 0;
    sp++;
    while (sp > 0) {
        sp--;
        uint32_t n = stack_node[sp];
        uint8_t done = stack_done[sp];
        if (done) {
            out[n] = t++;
            continue;
        }
        pre[n] = t++;
        stack_node[sp] = n;
        stack_done[sp] = 1;
        sp++;
        for (uint32_t j = kid_off[n]; j < kid_off[n + 1]; j++) {
            stack_node[sp] = kids[j];
            stack_done[sp] = 0;
            sp++;
        }
    }

    d->blk_to_num = blk_to_num; blk_to_num = NULL;
    d->pre = pre; pre = NULL;
    d->out = out; out = NULL;
    d->ok = 1;
    rc = 0;

cleanup:
    free(pred_cnt); free(succ_cnt); free(pred_off); free(succ_off);
    free(preds); free(succs); free(cur); free(seen);
    free(stack_node); free(stack_done); free(post); free(blk_to_num);
    free(num_idom); free(kid_cnt); free(kid_off); free(kids);
    free(pre); free(out); free(roots); free(order);
    return rc;
}

/* Returns:
 *   0  = unchanged (caller keeps its module untouched)
 *   1  = rewritten (out_words[0..*out_nwords-1] holds promoted SPIR-V;
 *        if out_removed != NULL, out_removed[0..*out_removed_n-1] holds promoted variable IDs)
 *  -1  = malformed / too large / OOM (caller falls back to Python)
 */
__attribute__((visibility("default")))
int spv_promote_locals(const uint32_t *in_words, size_t in_nwords,
                       uint32_t *out_words, size_t out_cap, size_t *out_nwords,
                       uint32_t *out_removed, size_t removed_cap, size_t *out_removed_n)
{
    if (!in_words || !out_words || !out_nwords || in_nwords < 5 || in_words[0] != SPV_MAGIC) return -1;
    if (out_cap < in_nwords) return -1;
    uint32_t bound = in_words[3];
    if (bound == 0 || bound > SPV_MAX_BOUND) return -1;

    uint32_t *work = (uint32_t *)malloc(in_nwords * sizeof(uint32_t));
    if (!work) return -1;
    memcpy(work, in_words, in_nwords * sizeof(uint32_t));

    InsSpan *ins = NULL;
    FnSpan *fns = NULL;
    uint8_t *is_deco = NULL;
    uint8_t *is_fvar = NULL;
    uint8_t *is_bad = NULL;
    uint8_t *is_good = NULL;
    uint8_t *all_good = NULL;
    uint8_t *has_store = NULL;
    uint32_t *store_blk = NULL;
    uint32_t *store_idx = NULL;
    uint32_t *store_val = NULL;
    int32_t *load_head = NULL;
    LoadNode *loads = NULL;
    uint8_t *has_remap = NULL;
    uint32_t *remap_to = NULL;
    int32_t *label_to_blk = NULL;
    Edge *raw_edges = NULL;
    InsSpan *body = NULL;
    InsSpan *next_body = NULL;
    U32Vec fvar_list = {0}, bad_list = {0}, good_list = {0}, remap_keys = {0}, all_good_list = {0};
    int rc = -1;

    size_t ins_cap = in_nwords / 2 + 8, n_ins = 0;
    ins = (InsSpan *)malloc(ins_cap * sizeof(InsSpan));
    if (!ins) goto cleanup;

    size_t pos = 5;
    size_t first_fn = (size_t)-1;
    while (pos < in_nwords) {
        uint32_t len = work[pos] >> 16;
        if (len == 0 || pos + len > in_nwords) goto cleanup;
        if (n_ins == ins_cap) {
            ins_cap *= 2;
            InsSpan *ni = (InsSpan *)realloc(ins, ins_cap * sizeof(InsSpan));
            if (!ni) goto cleanup;
            ins = ni;
        }
        ins[n_ins].off = (uint32_t)pos;
        ins[n_ins].len = len;
        if (first_fn == (size_t)-1 && (work[pos] & 0xffffu) == OP_FUNCTION) first_fn = n_ins;
        n_ins++;
        pos += len;
    }

    if (first_fn == (size_t)-1) {
        rc = 0;
        goto cleanup;
    }

    is_deco = (uint8_t *)calloc(bound, 1);
    if (!is_deco) goto cleanup;
    for (size_t k = 0; k < first_fn; k++) {
        uint32_t *x = work + ins[k].off;
        if ((x[0] & 0xffffu) == OP_DECORATE && ins[k].len >= 2 && x[1] < bound) is_deco[x[1]] = 1;
    }

    size_t fn_cap = 16, n_fns = 0;
    fns = (FnSpan *)malloc(fn_cap * sizeof(FnSpan));
    if (!fns) goto cleanup;
    int any_fvar = 0;
    for (size_t i = first_fn; i < n_ins; i++) {
        if ((work[ins[i].off] & 0xffffu) == OP_FUNCTION) {
            uint32_t a = (uint32_t)i;
            i++;
            while (i < n_ins) {
                uint32_t *x = work + ins[i].off;
                uint32_t op = x[0] & 0xffffu;
                if (op == OP_VARIABLE && ins[i].len == 4 && x[3] == SC_FUNCTION && x[2] < bound && !is_deco[x[2]]) {
                    any_fvar = 1;
                }
                if (op == OP_FUNCTION_END) break;
                i++;
            }
            if (i >= n_ins) goto cleanup;
            if (n_fns == fn_cap) {
                fn_cap *= 2;
                FnSpan *nf = (FnSpan *)realloc(fns, fn_cap * sizeof(FnSpan));
                if (!nf) goto cleanup;
                fns = nf;
            }
            fns[n_fns].start = a;
            fns[n_fns].end = (uint32_t)i;
            n_fns++;
        }
    }

    if (!n_fns || !any_fvar) {
        rc = 0;
        goto cleanup;
    }

    /* Per-ID scratch arrays (allocated once, reset in O(active) per pass) */
    is_fvar = (uint8_t *)calloc(bound, 1);
    is_bad = (uint8_t *)calloc(bound, 1);
    is_good = (uint8_t *)calloc(bound, 1);
    all_good = (uint8_t *)calloc(bound, 1);
    has_store = (uint8_t *)calloc(bound, 1);
    store_blk = (uint32_t *)malloc(bound * sizeof(uint32_t));
    store_idx = (uint32_t *)malloc(bound * sizeof(uint32_t));
    store_val = (uint32_t *)malloc(bound * sizeof(uint32_t));
    load_head = (int32_t *)malloc(bound * sizeof(int32_t));
    has_remap = (uint8_t *)calloc(bound, 1);
    remap_to = (uint32_t *)malloc(bound * sizeof(uint32_t));
    label_to_blk = (int32_t *)malloc(bound * sizeof(int32_t));
    if (!is_fvar || !is_bad || !is_good || !all_good || !has_store || !store_blk || !store_idx ||
        !store_val || !load_head || !has_remap || !remap_to || !label_to_blk) goto cleanup;
    memset(load_head, 0xff, bound * sizeof(int32_t));
    memset(label_to_blk, 0xff, bound * sizeof(int32_t));

    size_t loads_cap = 256, n_loads = 0;
    loads = (LoadNode *)malloc(loads_cap * sizeof(LoadNode));
    if (!loads) goto cleanup;

    size_t max_fn_len = 0;
    for (size_t fi = 0; fi < n_fns; fi++) {
        size_t fl = (size_t)(fns[fi].end - fns[fi].start + 1);
        if (fl > max_fn_len) max_fn_len = fl;
    }
    body = (InsSpan *)malloc(max_fn_len * sizeof(InsSpan));
    next_body = (InsSpan *)malloc(max_fn_len * sizeof(InsSpan));
    if (!body || !next_body) goto cleanup;

    uint32_t *fn_body_len = (uint32_t *)calloc(n_fns, sizeof(uint32_t));
    InsSpan **fn_body_saved = (InsSpan **)calloc(n_fns, sizeof(InsSpan *));
    if (!fn_body_len || !fn_body_saved) {
        free(fn_body_len); free(fn_body_saved);
        goto cleanup;
    }

    int any_changed = 0;
    for (size_t fi = 0; fi < n_fns; fi++) {
        uint32_t a = fns[fi].start, e = fns[fi].end;
        uint32_t blen = e - a + 1;
        memcpy(body, ins + a, blen * sizeof(InsSpan));

        fvar_list.len = 0;
        for (uint32_t i = 0; i < blen; i++) {
            uint32_t *x = work + body[i].off;
            if ((x[0] & 0xffffu) == OP_VARIABLE && body[i].len == 4 && x[3] == SC_FUNCTION && x[2] < bound && !is_deco[x[2]]) {
                if (!is_fvar[x[2]]) {
                    is_fvar[x[2]] = 1;
                    if (u32vec_push(&fvar_list, x[2]) < 0) goto fn_fail;
                }
            }
        }
        if (fvar_list.len == 0) continue;

        DomInfo dom;
        memset(&dom, 0, sizeof(dom));
        U32Vec blk_labels = {0};
        size_t edge_cap = 0, n_edges = 0;
        int changed_fn = 0;

        while (fvar_list.len > 0) {
            int need_cfg = !dom.ok;
            uint32_t cur_blk = 0;
            int has_blk = 0;
            bad_list.len = 0;
            good_list.len = 0;
            remap_keys.len = 0;
            n_loads = 0;

            if (need_cfg) {
                blk_labels.len = 0;
                n_edges = 0;
            }

            for (uint32_t idx = 0; idx < blen; idx++) {
                uint32_t *x = work + body[idx].off;
                uint32_t ilen = body[idx].len;
                uint32_t op = x[0] & 0xffffu;
                if (op == OP_LABEL && ilen >= 2) {
                    if (need_cfg) {
                        uint32_t lbl = x[1];
                        if (lbl >= bound) goto fn_inner_fail;
                        cur_blk = (uint32_t)blk_labels.len;
                        label_to_blk[lbl] = (int32_t)cur_blk;
                        if (u32vec_push(&blk_labels, lbl) < 0) goto fn_inner_fail;
                    } else {
                        int32_t b = label_to_blk[x[1]];
                        cur_blk = b >= 0 ? (uint32_t)b : 0;
                    }
                    has_blk = 1;
                    continue;
                }
                if (op == OP_BRANCH) {
                    if (need_cfg && has_blk && ilen >= 2) {
                        if (n_edges == edge_cap) {
                            edge_cap = edge_cap ? edge_cap * 2 : 64;
                            Edge *ne = (Edge *)realloc(raw_edges, edge_cap * sizeof(Edge));
                            if (!ne) goto fn_inner_fail;
                            raw_edges = ne;
                        }
                        raw_edges[n_edges].from = cur_blk;
                        raw_edges[n_edges].to = x[1];
                        n_edges++;
                    }
                    continue;
                }
                if (op == OP_BRANCH_CONDITIONAL) {
                    if (need_cfg && has_blk && ilen >= 4) {
                        if (n_edges + 2 > edge_cap) {
                            edge_cap = edge_cap ? edge_cap * 2 + 2 : 64;
                            Edge *ne = (Edge *)realloc(raw_edges, edge_cap * sizeof(Edge));
                            if (!ne) goto fn_inner_fail;
                            raw_edges = ne;
                        }
                        raw_edges[n_edges].from = cur_blk;
                        raw_edges[n_edges].to = x[2];
                        n_edges++;
                        raw_edges[n_edges].from = cur_blk;
                        raw_edges[n_edges].to = x[3];
                        n_edges++;
                    }
                    continue;
                }
                if (op == OP_SWITCH) {
                    if (need_cfg && has_blk && ilen >= 3) {
                        size_t need = 1 + (ilen > 4 ? (ilen - 4 + 1) / 2 : 0);
                        if (n_edges + need > edge_cap) {
                            edge_cap = (edge_cap + need) * 2;
                            Edge *ne = (Edge *)realloc(raw_edges, edge_cap * sizeof(Edge));
                            if (!ne) goto fn_inner_fail;
                            raw_edges = ne;
                        }
                        raw_edges[n_edges].from = cur_blk;
                        raw_edges[n_edges].to = x[2];
                        n_edges++;
                        for (uint32_t j = 4; j < ilen; j += 2) {
                            raw_edges[n_edges].from = cur_blk;
                            raw_edges[n_edges].to = x[j];
                            n_edges++;
                        }
                    }
                    continue;
                }
                if (op == OP_RETURN || op == OP_FUNCTION_END) continue;
                if (op == OP_VARIABLE && ilen >= 3 && x[2] < bound && is_fvar[x[2]]) continue;
                if (op == OP_STORE && ilen == 3 && x[1] < bound && is_fvar[x[1]] && !(x[2] < bound && is_fvar[x[2]])) {
                    uint32_t v = x[1];
                    if (has_store[v]) {
                        if (!is_bad[v]) { is_bad[v] = 1; if (u32vec_push(&bad_list, v) < 0) goto fn_inner_fail; }
                    } else {
                        has_store[v] = 1;
                        store_blk[v] = cur_blk;
                        store_idx[v] = idx;
                        store_val[v] = x[2];
                    }
                    continue;
                }
                if (op == OP_LOAD && ilen == 4 && x[3] < bound && is_fvar[x[3]]) {
                    uint32_t v = x[3];
                    if (n_loads == loads_cap) {
                        loads_cap *= 2;
                        LoadNode *nl = (LoadNode *)realloc(loads, loads_cap * sizeof(LoadNode));
                        if (!nl) goto fn_inner_fail;
                        loads = nl;
                    }
                    loads[n_loads].blk = cur_blk;
                    loads[n_loads].idx = idx;
                    loads[n_loads].res = x[2];
                    loads[n_loads].next = load_head[v];
                    load_head[v] = (int32_t)n_loads;
                    n_loads++;
                    continue;
                }
                for (uint32_t j = 1; j < ilen; j++) {
                    uint32_t w = x[j];
                    if (w < bound && is_fvar[w] && !is_bad[w]) {
                        is_bad[w] = 1;
                        if (u32vec_push(&bad_list, w) < 0) goto fn_inner_fail;
                    }
                }
            }

            if (need_cfg) {
                if (blk_labels.len == 0) break;
                size_t valid_edges = 0;
                for (size_t ei = 0; ei < n_edges; ei++) {
                    uint32_t tlbl = raw_edges[ei].to;
                    if (tlbl < bound && label_to_blk[tlbl] >= 0) {
                        raw_edges[valid_edges].from = raw_edges[ei].from;
                        raw_edges[valid_edges].to = (uint32_t)label_to_blk[tlbl];
                        valid_edges++;
                    }
                }
                if (build_dominance(&dom, (uint32_t)blk_labels.len, raw_edges, valid_edges) < 0) goto fn_inner_fail;
            }

            /* Decide good vars */
            for (size_t vi = 0; vi < fvar_list.len; vi++) {
                uint32_t v = fvar_list.data[vi];
                if (is_bad[v]) continue;
                int32_t lh = load_head[v];
                if (!has_store[v]) {
                    if (lh < 0) {
                        is_good[v] = 1;
                        if (u32vec_push(&good_list, v) < 0) goto fn_inner_fail;
                    }
                    continue;
                }
                uint32_t sblk = store_blk[v], sidx = store_idx[v], val = store_val[v];
                int ok = 1;
                for (int32_t li = lh; li >= 0; li = loads[li].next) {
                    uint32_t lblk = loads[li].blk, lidx = loads[li].idx;
                    if (!((lblk == sblk && lidx > sidx) || (lblk != sblk && dom_dominates(&dom, sblk, lblk)))) {
                        ok = 0;
                        break;
                    }
                }
                if (ok) {
                    is_good[v] = 1;
                    if (u32vec_push(&good_list, v) < 0) goto fn_inner_fail;
                    for (int32_t li = lh; li >= 0; li = loads[li].next) {
                        uint32_t lres = loads[li].res;
                        if (lres >= bound) goto fn_inner_fail;
                        if (!has_remap[lres]) {
                            has_remap[lres] = 1;
                            if (u32vec_push(&remap_keys, lres) < 0) goto fn_inner_fail;
                        }
                        remap_to[lres] = val;
                    }
                }
            }

            /* Reset per-pass store/load arrays in O(fvar_list.len) */
            for (size_t vi = 0; vi < fvar_list.len; vi++) {
                uint32_t v = fvar_list.data[vi];
                has_store[v] = 0;
                load_head[v] = -1;
            }

            if (good_list.len == 0) break;

            /* Resolve chained remaps (guard against degenerate cycles) */
            if (remap_keys.len > 0) {
                for (size_t ki = 0; ki < remap_keys.len; ki++) {
                    uint32_t k = remap_keys.data[ki];
                    uint32_t v = remap_to[k];
                    uint32_t steps = 0;
                    while (v < bound && has_remap[v]) {
                        v = remap_to[v];
                        if (++steps > bound) goto fn_inner_fail;
                    }
                    remap_to[k] = v;
                }
            }

            /* Filter & remap body */
            uint32_t nblen = 0;
            int do_remap = remap_keys.len > 0;
            for (uint32_t idx = 0; idx < blen; idx++) {
                uint32_t *x = work + body[idx].off;
                uint32_t ilen = body[idx].len;
                uint32_t op = x[0] & 0xffffu;
                if (op == OP_VARIABLE && ilen >= 3 && x[2] < bound && is_good[x[2]]) continue;
                if (op == OP_STORE && ilen == 3 && x[1] < bound && is_good[x[1]]) continue;
                if (op == OP_LOAD && ilen == 4 && x[3] < bound && is_good[x[3]]) continue;
                if (do_remap) remap_operands(x, ilen, has_remap, remap_to, bound);
                next_body[nblen++] = body[idx];
            }
            InsSpan *tmp = body; body = next_body; next_body = tmp;
            blen = nblen;
            changed_fn = 1;

            /* Update all_good and clear per-pass flags */
            for (size_t gi = 0; gi < good_list.len; gi++) {
                uint32_t v = good_list.data[gi];
                is_good[v] = 0;
                is_fvar[v] = 0;
                if (!all_good[v]) {
                    all_good[v] = 1;
                    if (u32vec_push(&all_good_list, v) < 0) goto fn_inner_fail;
                }
            }
            for (size_t bi = 0; bi < bad_list.len; bi++) {
                uint32_t v = bad_list.data[bi];
                is_bad[v] = 0;
                is_fvar[v] = 0;
            }
            for (size_t ki = 0; ki < remap_keys.len; ki++) {
                has_remap[remap_keys.data[ki]] = 0;
            }
            /* Compact fvar_list to remaining active fvars */
            size_t nf = 0;
            for (size_t vi = 0; vi < fvar_list.len; vi++) {
                uint32_t v = fvar_list.data[vi];
                if (is_fvar[v]) fvar_list.data[nf++] = v;
            }
            fvar_list.len = nf;
        }

        /* Clean up remaining per-function flags */
        for (size_t vi = 0; vi < fvar_list.len; vi++) {
            uint32_t v = fvar_list.data[vi];
            is_fvar[v] = 0;
            is_bad[v] = 0;
            is_good[v] = 0;
            has_store[v] = 0;
            load_head[v] = -1;
        }
        for (size_t gi = 0; gi < good_list.len; gi++) is_good[good_list.data[gi]] = 0;
        for (size_t bi = 0; bi < bad_list.len; bi++) is_bad[bad_list.data[bi]] = 0;
        for (size_t ki = 0; ki < remap_keys.len; ki++) has_remap[remap_keys.data[ki]] = 0;
        for (size_t li = 0; li < blk_labels.len; li++) label_to_blk[blk_labels.data[li]] = -1;
        free(blk_labels.data);
        dom_free(&dom);

        if (changed_fn) {
            InsSpan *saved = (InsSpan *)malloc((size_t)blen * sizeof(InsSpan));
            if (!saved) goto fn_fail;
            memcpy(saved, body, (size_t)blen * sizeof(InsSpan));
            fn_body_saved[fi] = saved;
            fn_body_len[fi] = blen;
            any_changed = 1;
        }
        continue;

fn_inner_fail:
        for (size_t vi = 0; vi < fvar_list.len; vi++) {
            uint32_t v = fvar_list.data[vi];
            is_fvar[v] = 0; is_bad[v] = 0; is_good[v] = 0; has_store[v] = 0; load_head[v] = -1;
        }
        for (size_t li = 0; li < blk_labels.len; li++) label_to_blk[blk_labels.data[li]] = -1;
        free(blk_labels.data);
        dom_free(&dom);
fn_fail:
        for (size_t j = 0; j < n_fns; j++) free(fn_body_saved[j]);
        free(fn_body_saved); free(fn_body_len);
        goto cleanup;
    }

    if (!any_changed) {
        for (size_t j = 0; j < n_fns; j++) free(fn_body_saved[j]);
        free(fn_body_saved); free(fn_body_len);
        rc = 0;
        goto cleanup;
    }

    /* Rebuild flat SPIR-V buffer */
    size_t ow = 5;
    memcpy(out_words, work, 5 * sizeof(uint32_t));
    for (size_t k = 0; k < first_fn; k++) {
        uint32_t *x = work + ins[k].off;
        uint32_t op = x[0] & 0xffffu;
        if ((op == OP_NAME || op == OP_DECORATE) && ins[k].len >= 2 && x[1] < bound && all_good[x[1]]) continue;
        memcpy(out_words + ow, x, ins[k].len * sizeof(uint32_t));
        ow += ins[k].len;
    }
    size_t ip = first_fn;
    for (size_t fi = 0; fi < n_fns; fi++) {
        uint32_t a = fns[fi].start, e = fns[fi].end;
        while (ip < a) {
            uint32_t *x = work + ins[ip].off;
            memcpy(out_words + ow, x, ins[ip].len * sizeof(uint32_t));
            ow += ins[ip].len;
            ip++;
        }
        if (fn_body_saved[fi]) {
            InsSpan *sb = fn_body_saved[fi];
            uint32_t sbl = fn_body_len[fi];
            for (uint32_t j = 0; j < sbl; j++) {
                memcpy(out_words + ow, work + sb[j].off, sb[j].len * sizeof(uint32_t));
                ow += sb[j].len;
            }
        } else {
            for (uint32_t j = a; j <= e; j++) {
                memcpy(out_words + ow, work + ins[j].off, ins[j].len * sizeof(uint32_t));
                ow += ins[j].len;
            }
        }
        ip = (size_t)e + 1;
    }
    while (ip < n_ins) {
        uint32_t *x = work + ins[ip].off;
        memcpy(out_words + ow, x, ins[ip].len * sizeof(uint32_t));
        ow += ins[ip].len;
        ip++;
    }

    *out_nwords = ow;
    if (out_removed && out_removed_n) {
        if (all_good_list.len <= removed_cap) {
            if (all_good_list.len > 0) memcpy(out_removed, all_good_list.data, all_good_list.len * sizeof(uint32_t));
            *out_removed_n = all_good_list.len;
        } else {
            *out_removed_n = (size_t)-1; /* caller should fall back to full m.index() */
        }
    }
    for (size_t j = 0; j < n_fns; j++) free(fn_body_saved[j]);
    free(fn_body_saved); free(fn_body_len);
    rc = 1;

cleanup:
    free(work); free(ins); free(fns); free(is_deco);
    free(is_fvar); free(is_bad); free(is_good); free(all_good);
    free(has_store); free(store_blk); free(store_idx); free(store_val);
    free(load_head); free(loads); free(has_remap); free(remap_to);
    free(label_to_blk); free(raw_edges); free(body); free(next_body);
    free(fvar_list.data); free(bad_list.data); free(good_list.data);
    free(remap_keys.data); free(all_good_list.data);
    return rc;
}

static int spv_str_eq(const uint32_t *w, uint32_t nwords, const char *s)
{
    size_t slen = strlen(s);
    size_t max_bytes = (size_t)nwords * 4u;
    if (slen >= max_bytes) return 0;
    const char *p = (const char *)w;
    return memcmp(p, s, slen) == 0 && p[slen] == '\0';
}

static int is_subgroup_op(uint32_t op)
{
    return (op >= 333u && op <= 366u) || op == 4421u || op == 4422u ||
           op == 4428u || op == 4429u || op == 4430u || op == 4432u;
}

static int is_subgroup_builtin(uint32_t b)
{
    return b == 36u || b == 37u || b == 40u || b == 41u ||
           (b >= 4416u && b <= 4420u);
}

static int is_subgroup_cap(uint32_t c)
{
    return (c >= 61u && c <= 68u) || c == 4423u || c == 4431u;
}

static int is_interlock_cap(uint32_t c)
{
    return c == 5363u || c == 5372u || c == 5378u;
}

static int is_interlock_mode(uint32_t m)
{
    return m >= 5366u && m <= 5371u;
}

static int cmp_u32(const void *a, const void *b)
{
    uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

typedef struct {
    uint32_t ins_idx;
    uint16_t op_pos;
} UseRef;

static int int_bits_rec(uint32_t val, uint32_t bound, uint32_t gen, uint32_t *seen_gen,
                        int depth, const uint32_t *words, const InsSpan *ins,
                        const int32_t *use_head, const UseRef *uses, const int32_t *use_next,
                        const uint8_t *is_int_or_ivec, const int32_t *var_sc)
{
    if (val >= bound) return 0;
    if (seen_gen[val] == gen) return 1;
    if (depth > 256) return -1;
    seen_gen[val] = gen;
    int32_t ui = use_head[val];
    if (ui < 0) return 0;
    for (; ui >= 0; ui = use_next[ui]) {
        uint32_t k = uses[ui].ins_idx;
        uint32_t p = uses[ui].op_pos;
        const uint32_t *x = words + ins[k].off;
        uint32_t op = x[0] & 0xffffu;
        if (op == OP_BITCAST && ins[k].len >= 2 && x[1] < bound && is_int_or_ivec[x[1]]) continue;
        if ((op == OP_COPY_OBJECT || op == OP_COMPOSITE_EXTRACT) && p == 3 && ins[k].len >= 3) {
            int r = int_bits_rec(x[2], bound, gen, seen_gen, depth + 1, words, ins, use_head, uses, use_next, is_int_or_ivec, var_sc);
            if (r <= 0) return r;
            continue;
        }
        if (op == OP_STORE && p == 2 && ins[k].len >= 2) {
            uint32_t var = x[1];
            if (var >= bound || var_sc[var] != (int32_t)SC_FUNCTION) return 0;
            for (int32_t vi = use_head[var]; vi >= 0; vi = use_next[vi]) {
                uint32_t vk = uses[vi].ins_idx;
                const uint32_t *y = words + ins[vk].off;
                uint32_t yop = y[0] & 0xffffu;
                if (yop != OP_LOAD && yop != OP_STORE) return 0;
            }
            for (int32_t vi = use_head[var]; vi >= 0; vi = use_next[vi]) {
                uint32_t vk = uses[vi].ins_idx;
                uint32_t vp = uses[vi].op_pos;
                const uint32_t *y = words + ins[vk].off;
                if ((y[0] & 0xffffu) == OP_LOAD && vp == 3 && ins[vk].len >= 3) {
                    int r = int_bits_rec(y[2], bound, gen, seen_gen, depth + 1, words, ins, use_head, uses, use_next, is_int_or_ivec, var_sc);
                    if (r <= 0) return r;
                }
            }
            continue;
        }
        return 0;
    }
    return 1;
}

/* Exact C99 port of vk_android_spv.py integer_only_inputs() on flat SPIR-V words (no Module parse).
 * Returns 0 on success (out_locs[0..*out_n-1] sorted), -1 to fall back to Python. */
__attribute__((visibility("default")))
int spv_integer_only_inputs(const uint32_t *in_words, size_t in_nwords,
                            uint32_t *out_locs, size_t out_cap, size_t *out_n)
{
    if (!in_words || !out_locs || !out_n || in_nwords < 5 || in_words[0] != SPV_MAGIC) return -1;
    uint32_t bound = in_words[3];
    if (bound == 0 || bound > SPV_MAX_FAST_BOUND) return -1;

    InsSpan *ins = NULL;
    uint32_t *type_off = NULL;
    uint8_t *is_int = NULL;
    uint8_t *is_int_or_ivec = NULL;
    int32_t *var_sc = NULL;
    uint32_t *var_ptr = NULL;
    uint8_t *has_loc = NULL;
    uint32_t *loc_of = NULL;
    int32_t *use_head = NULL;
    UseRef *uses = NULL;
    int32_t *use_next = NULL;
    uint32_t *seen_gen = NULL;
    U32Vec cand_vals = {0};
    int rc = -1;

    size_t ins_cap = in_nwords / 2 + 8, n_ins = 0;
    ins = (InsSpan *)malloc(ins_cap * sizeof(InsSpan));
    if (!ins) goto cleanup;

    size_t pos = 5, first_fn = (size_t)-1, entry_idx = (size_t)-1;
    size_t total_uses = 0;
    while (pos < in_nwords) {
        uint32_t len = in_words[pos] >> 16;
        if (len == 0 || pos + len > in_nwords) goto cleanup;
        if (n_ins == ins_cap) {
            ins_cap *= 2;
            InsSpan *ni = (InsSpan *)realloc(ins, ins_cap * sizeof(InsSpan));
            if (!ni) goto cleanup;
            ins = ni;
        }
        uint32_t op = in_words[pos] & 0xffffu;
        ins[n_ins].off = (uint32_t)pos;
        ins[n_ins].len = len;
        if (first_fn == (size_t)-1) {
            if (op == OP_FUNCTION) first_fn = n_ins;
            else if (op == OP_ENTRY_POINT) entry_idx = n_ins;
        }
        if (op == OP_LOAD) total_uses += (len > 3) ? 1u : 0u;
        else if (op == OP_STORE) total_uses += (len > 2) ? 2u : (len > 1 ? 1u : 0u);
        else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) total_uses += (len > 3) ? (len - 3u) : 0u;
        else if (op == OP_COMPOSITE_EXTRACT || op == OP_COPY_OBJECT || op == OP_BITCAST) total_uses += (len > 3) ? 1u : 0u;
        else if (op == OP_ENTRY_POINT || op == OP_NAME || op == OP_DECORATE || op == OP_MEMBER_DECORATE) {}
        else total_uses += (len > 1) ? (len - 1u) : 0u;
        n_ins++;
        pos += len;
    }

    if (entry_idx == (size_t)-1) {
        *out_n = 0;
        rc = 0;
        goto cleanup;
    }
    if (first_fn == (size_t)-1) first_fn = n_ins;

    type_off = (uint32_t *)calloc(bound, sizeof(uint32_t));
    is_int = (uint8_t *)calloc(bound, 1);
    is_int_or_ivec = (uint8_t *)calloc(bound, 1);
    var_sc = (int32_t *)malloc(bound * sizeof(int32_t));
    var_ptr = (uint32_t *)calloc(bound, sizeof(uint32_t));
    has_loc = (uint8_t *)calloc(bound, 1);
    loc_of = (uint32_t *)calloc(bound, sizeof(uint32_t));
    if (!type_off || !is_int || !is_int_or_ivec || !var_sc || !var_ptr || !has_loc || !loc_of) goto cleanup;
    memset(var_sc, 0xff, bound * sizeof(int32_t));

    for (size_t k = 0; k < first_fn; k++) {
        const uint32_t *x = in_words + ins[k].off;
        uint32_t len = ins[k].len;
        uint32_t op = x[0] & 0xffffu;
        if (op >= 19u && op <= 39u && len >= 2 && x[1] < bound) {
            type_off[x[1]] = ins[k].off;
            if (op == OP_TYPE_INT) {
                is_int[x[1]] = 1;
                is_int_or_ivec[x[1]] = 1;
            }
        } else if (op == OP_DECORATE && len >= 4 && x[1] < bound && x[2] == DEC_LOCATION) {
            has_loc[x[1]] = 1;
            loc_of[x[1]] = x[3];
        } else if (op == OP_VARIABLE && len >= 4 && x[2] < bound) {
            var_ptr[x[2]] = x[1];
            var_sc[x[2]] = (int32_t)x[3];
        }
    }
    for (size_t k = first_fn; k < n_ins; k++) {
        const uint32_t *x = in_words + ins[k].off;
        if ((x[0] & 0xffffu) == OP_VARIABLE && ins[k].len >= 4 && x[2] < bound) {
            var_ptr[x[2]] = x[1];
            var_sc[x[2]] = (int32_t)x[3];
        }
    }
    for (size_t k = 0; k < first_fn; k++) {
        const uint32_t *x = in_words + ins[k].off;
        if ((x[0] & 0xffffu) == OP_TYPE_VECTOR && ins[k].len >= 3 && x[1] < bound && x[2] < bound && is_int[x[2]]) {
            is_int_or_ivec[x[1]] = 1;
        }
    }

    /* Find entry point interface IDs */
    const uint32_t *ep = in_words + ins[entry_idx].off;
    uint32_t ep_len = ins[entry_idx].len;
    uint32_t ep_i = 3;
    while (ep_i < ep_len) {
        uint32_t w = ep[ep_i++];
        if ((w & 0xffu) == 0u || (w & 0xff00u) == 0u || (w & 0xff0000u) == 0u || (w & 0xff000000u) == 0u) break;
    }

    /* Collect non-integer Input vars first; if none, return immediately without building use-lists. */
    int any_cand = 0;
    for (uint32_t i = ep_i; i < ep_len; i++) {
        uint32_t vid = ep[i];
        if (vid < bound && var_sc[vid] == (int32_t)SC_INPUT && has_loc[vid]) {
            uint32_t ptr = var_ptr[vid];
            if (ptr < bound && type_off[ptr]) {
                const uint32_t *pt = in_words + type_off[ptr];
                if ((pt[0] & 0xffffu) == OP_TYPE_POINTER && (pt[0] >> 16) >= 4 && pt[3] < bound) {
                    if (!is_int_or_ivec[pt[3]]) { any_cand = 1; break; }
                }
            }
        }
    }
    if (!any_cand) {
        *out_n = 0;
        rc = 0;
        goto cleanup;
    }

    use_head = (int32_t *)malloc(bound * sizeof(int32_t));
    uses = total_uses ? (UseRef *)malloc(total_uses * sizeof(UseRef)) : NULL;
    use_next = total_uses ? (int32_t *)malloc(total_uses * sizeof(int32_t)) : NULL;
    seen_gen = (uint32_t *)calloc(bound, sizeof(uint32_t));
    if (!use_head || (total_uses && (!uses || !use_next)) || !seen_gen) goto cleanup;
    memset(use_head, 0xff, bound * sizeof(int32_t));

    /* Iterate in reverse so forward traversal of linked lists preserves instruction order. */
    size_t ucount = 0;
    for (size_t k = n_ins; k-- > 0;) {
        const uint32_t *x = in_words + ins[k].off;
        uint32_t len = ins[k].len;
        uint32_t op = x[0] & 0xffffu;
        if (op == OP_ENTRY_POINT || op == OP_NAME || op == OP_DECORATE || op == OP_MEMBER_DECORATE) continue;
        if (op == OP_LOAD || op == OP_COMPOSITE_EXTRACT || op == OP_COPY_OBJECT || op == OP_BITCAST) {
            if (len > 3 && x[3] < bound) {
                uses[ucount].ins_idx = (uint32_t)k; uses[ucount].op_pos = 3;
                use_next[ucount] = use_head[x[3]]; use_head[x[3]] = (int32_t)ucount++;
            }
        } else if (op == OP_STORE) {
            if (len > 2 && x[2] < bound) {
                uses[ucount].ins_idx = (uint32_t)k; uses[ucount].op_pos = 2;
                use_next[ucount] = use_head[x[2]]; use_head[x[2]] = (int32_t)ucount++;
            }
            if (len > 1 && x[1] < bound) {
                uses[ucount].ins_idx = (uint32_t)k; uses[ucount].op_pos = 1;
                use_next[ucount] = use_head[x[1]]; use_head[x[1]] = (int32_t)ucount++;
            }
        } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) {
            for (uint32_t p = len; p-- > 3;) {
                if (x[p] < bound) {
                    uses[ucount].ins_idx = (uint32_t)k; uses[ucount].op_pos = (uint16_t)p;
                    use_next[ucount] = use_head[x[p]]; use_head[x[p]] = (int32_t)ucount++;
                }
            }
        } else {
            for (uint32_t p = len; p-- > 1;) {
                if (x[p] < bound) {
                    uses[ucount].ins_idx = (uint32_t)k; uses[ucount].op_pos = (uint16_t)p;
                    use_next[ucount] = use_head[x[p]]; use_head[x[p]] = (int32_t)ucount++;
                }
            }
        }
    }

    size_t n_out = 0;
    uint32_t gen = 0;
    for (uint32_t i = ep_i; i < ep_len; i++) {
        uint32_t vid = ep[i];
        if (vid >= bound || var_sc[vid] != (int32_t)SC_INPUT || !has_loc[vid]) continue;
        uint32_t ptr = var_ptr[vid];
        if (ptr >= bound || !type_off[ptr]) continue;
        const uint32_t *pt = in_words + type_off[ptr];
        if ((pt[0] & 0xffffu) != OP_TYPE_POINTER || (pt[0] >> 16) < 4 || pt[3] >= bound) continue;
        if (is_int_or_ivec[pt[3]]) continue;

        cand_vals.len = 0;
        int ok = 1;
        for (int32_t ui = use_head[vid]; ui >= 0; ui = use_next[ui]) {
            uint32_t k = uses[ui].ins_idx;
            uint32_t p = uses[ui].op_pos;
            const uint32_t *x = in_words + ins[k].off;
            uint32_t op = x[0] & 0xffffu;
            if (op == OP_LOAD && p == 3 && ins[k].len >= 3) {
                if (u32vec_push(&cand_vals, x[2]) < 0) goto cleanup;
            } else if ((op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && p == 3 && ins[k].len >= 3) {
                uint32_t ac = x[2];
                if (ac >= bound) { ok = 0; continue; }
                for (int32_t ai = use_head[ac]; ai >= 0; ai = use_next[ai]) {
                    uint32_t ak = uses[ai].ins_idx;
                    uint32_t ap = uses[ai].op_pos;
                    const uint32_t *y = in_words + ins[ak].off;
                    if ((y[0] & 0xffffu) == OP_LOAD && ap == 3 && ins[ak].len >= 3) {
                        if (u32vec_push(&cand_vals, y[2]) < 0) goto cleanup;
                    } else {
                        ok = 0;
                    }
                }
            } else {
                ok = 0;
            }
        }
        if (ok && cand_vals.len > 0) {
            int all_ok = 1;
            for (size_t vi = 0; vi < cand_vals.len; vi++) {
                gen++;
                if (gen == 0) { memset(seen_gen, 0, bound * sizeof(uint32_t)); gen = 1; }
                int r = int_bits_rec(cand_vals.data[vi], bound, gen, seen_gen, 0, in_words, ins, use_head, uses, use_next, is_int_or_ivec, var_sc);
                if (r < 0) goto cleanup;
                if (r == 0) { all_ok = 0; break; }
            }
            if (all_ok) {
                if (n_out >= out_cap) goto cleanup;
                out_locs[n_out++] = loc_of[vid];
            }
        }
    }
    if (n_out > 1) qsort(out_locs, n_out, sizeof(uint32_t), cmp_u32);
    *out_n = n_out;
    rc = 0;

cleanup:
    free(ins); free(type_off); free(is_int); free(is_int_or_ivec);
    free(var_sc); free(var_ptr); free(has_loc); free(loc_of);
    free(use_head); free(uses); free(use_next); free(seen_gen);
    free(cand_vals.data);
    return rc;
}

/* Combined fast prepass on flat SPIR-V words:
 *   1. strip_unused_caps
 *   2. precise_minmax
 *   3. safe_inversesqrt
 *   4. txq_extra_components
 *   5. conservative needs bitmask for all remaining Python passes
 *   6. optionally promote_locals (when do_promote != 0 and no lower_image_offsets/simplify_helpers/hmma needed)
 * Returns:
 *   0  = success (out_words[0..*out_nwords-1] valid; may equal in_words length if unchanged)
 *  -2  = out_cap too small (caller retries with a larger buffer, >= *out_nwords)
 *  -1  = malformed / too large / OOM (caller falls back to Python)
 */
__attribute__((visibility("default")))
int spv_prepass(const uint32_t *in_words, size_t in_nwords,
                uint32_t *out_words, size_t out_cap, size_t *out_nwords,
                int do_promote,
                uint32_t *out_needs, uint32_t *out_nprecise,
                uint32_t *out_dropped, size_t dropped_cap, size_t *out_ndropped)
{
    if (!in_words || !out_words || !out_nwords || !out_needs || !out_nprecise || in_nwords < 5 || in_words[0] != SPV_MAGIC) return -1;
    uint32_t bound = in_words[3];
    if (bound == 0 || bound > SPV_MAX_FAST_BOUND) return -1;

    InsSpan *ins = NULL;
    uint32_t *type_off = NULL;
    uint8_t *is_deco = NULL;
    uint8_t *is_glsl = NULL;
    uint8_t *is_sup_name = NULL;
    uint8_t *is_img_buf_s1 = NULL;
    uint8_t *is_desc_type = NULL;
    uint8_t *is_arr_desc = NULL;
    uint8_t *is_ptr_func = NULL;
    uint8_t *is_ptr_uc_arr = NULL;
    uint32_t *txq_type = NULL;
    U32Vec rsq_sites = {0}, txq_bad = {0};
    uint32_t *work = NULL;
    int rc = -1;

    size_t ins_cap = in_nwords / 2 + 8, n_ins = 0;
    ins = (InsSpan *)malloc(ins_cap * sizeof(InsSpan));
    type_off = (uint32_t *)calloc(bound, sizeof(uint32_t));
    is_deco = (uint8_t *)calloc(bound, 1);
    is_glsl = (uint8_t *)calloc(bound, 1);
    is_sup_name = (uint8_t *)calloc(bound, 1);
    is_img_buf_s1 = (uint8_t *)calloc(bound, 1);
    is_desc_type = (uint8_t *)calloc(bound, 1);
    is_arr_desc = (uint8_t *)calloc(bound, 1);
    is_ptr_func = (uint8_t *)calloc(bound, 1);
    is_ptr_uc_arr = (uint8_t *)calloc(bound, 1);
    txq_type = (uint32_t *)calloc(bound, sizeof(uint32_t));
    if (!ins || !type_off || !is_deco || !is_glsl || !is_sup_name || !is_img_buf_s1 ||
        !is_desc_type || !is_arr_desc || !is_ptr_func || !is_ptr_uc_arr || !txq_type) goto cleanup;

    size_t pos = 5, first_fn = (size_t)-1;
    uint32_t entry_fn = 0;
    uint32_t glsl_id = 0, f32_id = 0, i32_id = 0, tiny_id = 0, one_id = 0;
    int has_f64_cap = 0, has_il_cap = 0, has_sg_cap = 0;
    int has_f64_type = 0, has_il_op = 0, has_sg_use = 0;
    int has_sup_var = 0, has_sampled_img = 0, has_op_image = 0, has_non_entry_fn = 0;
    int has_cur_fn_is_non_entry = 0;
    uint32_t needs = 0;

    while (pos < in_nwords) {
        uint32_t len = in_words[pos] >> 16;
        if (len == 0 || pos + len > in_nwords) goto cleanup;
        if (n_ins == ins_cap) {
            ins_cap *= 2;
            InsSpan *ni = (InsSpan *)realloc(ins, ins_cap * sizeof(InsSpan));
            if (!ni) goto cleanup;
            ins = ni;
        }
        const uint32_t *x = in_words + pos;
        uint32_t op = x[0] & 0xffffu;
        ins[n_ins].off = (uint32_t)pos;
        ins[n_ins].len = len;
        if (first_fn == (size_t)-1) {
            if (op == OP_FUNCTION) {
                first_fn = n_ins;
                has_cur_fn_is_non_entry = (len >= 3 && x[2] != entry_fn);
                if (has_cur_fn_is_non_entry) has_non_entry_fn = 1;
            } else if (op == OP_CAPABILITY && len >= 2) {
                if (x[1] == CAP_FLOAT64) has_f64_cap = 1;
                else if (is_interlock_cap(x[1])) has_il_cap = 1;
                else if (is_subgroup_cap(x[1])) has_sg_cap = 1;
            } else if (op == OP_EXT_INST_IMPORT && len >= 3 && x[1] < bound && spv_str_eq(x + 2, len - 2, "GLSL.std.450")) {
                is_glsl[x[1]] = 1;
                if (!glsl_id) glsl_id = x[1];
            } else if (op == OP_ENTRY_POINT && len >= 3) {
                entry_fn = x[2];
            } else if (op == OP_NAME && len >= 3 && x[1] < bound) {
                if (spv_str_eq(x + 2, len - 2, "support_buffer")) is_sup_name[x[1]] = 1;
                else if (spv_str_eq(x + 2, len - 2, "dmsh_hmma16816_f16")) needs |= SPV_NEED_HMMA;
            } else if (op == OP_DECORATE && len >= 2 && x[1] < bound) {
                is_deco[x[1]] = 1;
                if (len >= 4 && x[2] == DEC_BUILTIN) {
                    if (is_subgroup_builtin(x[3])) has_sg_use = 1;
                    if (x[3] == BUILTIN_VIEWPORT_INDEX || x[3] == BUILTIN_VIEWPORT_MASK_NV) needs |= SPV_NEED_PRIVATE_VP;
                }
            } else if (op == OP_MEMBER_DECORATE && len >= 5 && x[3] == DEC_BUILTIN) {
                if (is_subgroup_builtin(x[4])) has_sg_use = 1;
            } else if (op >= 19u && op <= 39u && len >= 2 && x[1] < bound) {
                type_off[x[1]] = (uint32_t)pos;
                if (op == OP_TYPE_FLOAT && len >= 3) {
                    if (x[2] == 64u) has_f64_type = 1;
                    else if (x[2] == 32u && !f32_id) f32_id = x[1];
                } else if (op == OP_TYPE_INT && len >= 4 && x[2] == 32u && x[3] == 1u && !i32_id) {
                    i32_id = x[1];
                } else if (op == OP_TYPE_IMAGE && len >= 9) {
                    is_desc_type[x[1]] = 1;
                    if (x[3] == DIM_BUFFER && x[7] == 1u) is_img_buf_s1[x[1]] = 1;
                    if (x[7] == 2u && x[8] == 0u) needs |= SPV_NEED_FORMATLESS_CAPS;
                } else if (op == OP_TYPE_SAMPLER) {
                    is_desc_type[x[1]] = 1;
                } else if (op == OP_TYPE_SAMPLED_IMAGE && len >= 3) {
                    is_desc_type[x[1]] = 1;
                    has_sampled_img = 1;
                    if (x[2] < bound && is_img_buf_s1[x[2]]) needs |= SPV_NEED_BUFFER_TEX;
                } else if ((op == OP_TYPE_ARRAY || op == OP_TYPE_RUNTIME_ARRAY) && len >= 3) {
                    if (x[2] < bound && (is_desc_type[x[2]] || is_arr_desc[x[2]])) is_arr_desc[x[1]] = 1;
                } else if (op == OP_TYPE_POINTER && len >= 4) {
                    if (x[2] == SC_FUNCTION) is_ptr_func[x[1]] = 1;
                    else if (x[2] == SC_UNIFORM_CONSTANT && x[3] < bound && is_arr_desc[x[3]]) is_ptr_uc_arr[x[1]] = 1;
                }
            } else if (op == OP_CONSTANT && len == 4) {
                if (f32_id && x[1] == f32_id && x[3] == 0x00800000u && !tiny_id) tiny_id = x[2];
                if (i32_id && x[1] == i32_id && x[3] == 1u && !one_id) one_id = x[2];
            } else if (op == OP_VARIABLE && len >= 4 && x[2] < bound) {
                if (x[3] == SC_UNIFORM && is_sup_name[x[2]]) has_sup_var = 1;
                else if (x[3] == SC_UNIFORM_CONSTANT && x[1] < bound && is_ptr_uc_arr[x[1]]) needs |= SPV_NEED_NONUNIFORM;
            }
        } else {
            if (op == OP_FUNCTION) {
                has_cur_fn_is_non_entry = (len >= 3 && x[2] != entry_fn);
                if (has_cur_fn_is_non_entry) has_non_entry_fn = 1;
            } else if (op == OP_FUNCTION_PARAMETER && has_cur_fn_is_non_entry && len >= 2 && x[1] < bound && is_ptr_func[x[1]]) {
                needs |= SPV_NEED_SIMPLIFY_HELPER;
            } else if (op == OP_VARIABLE && len == 4 && x[3] == SC_FUNCTION && x[2] < bound && !is_deco[x[2]]) {
                needs |= SPV_NEED_PROMOTE;
            } else if (op == OP_CONVERT_U_TO_PTR && has_cur_fn_is_non_entry) {
                needs |= (SPV_NEED_SIMPLIFY_HELPER | SPV_NEED_LOOP_POOL | SPV_NEED_CACHE_RAW_LOAD);
            } else if (op == OP_IMAGE_FETCH && len >= 6 && (x[5] & 0x10u)) {
                needs |= SPV_NEED_LOWER_IMG_OFF;
            } else if ((op == OP_IMAGE_SAMPLE_IMPL || op == OP_IMAGE_SAMPLE_EXPL) && len >= 6 && (x[5] & 0x10u)) {
                needs |= SPV_NEED_LOWER_IMG_OFF;
            } else if ((op == OP_IMAGE_SAMPLE_DREF_IMPL || op == OP_IMAGE_SAMPLE_DREF_EXPL) && len >= 7 && (x[6] & 0x10u)) {
                needs |= SPV_NEED_LOWER_IMG_OFF;
            } else if (op == OP_IMAGE) {
                has_op_image = 1;
            } else if ((op == OP_IMAGE_QUERY_SIZE_LOD || op == OP_IMAGE_QUERY_SIZE) && len >= 4 && x[2] < bound) {
                txq_type[x[2]] = x[1];
                needs |= SPV_NEED_TXQ_EXTRA;
            } else if (op == OP_BEGIN_INTERLOCK_EXT || op == OP_END_INTERLOCK_EXT) {
                has_il_op = 1;
            } else if (is_subgroup_op(op)) {
                has_sg_use = 1;
            } else if (op == OP_EXT_INST && len == 6 && x[3] < bound && is_glsl[x[3]] && x[4] == GLSL_INVERSE_SQRT && f32_id && x[1] == f32_id && x[3] == glsl_id) {
                needs |= SPV_NEED_SAFE_RSQ;
                if (u32vec_push(&rsq_sites, (uint32_t)n_ins) < 0) goto cleanup;
            }
        }
        n_ins++;
        pos += len;
    }

    if (first_fn == (size_t)-1) first_fn = n_ins;
    if (has_sup_var && has_non_entry_fn) needs |= SPV_NEED_SCALE_IDENTITY;
    if (has_sampled_img && has_op_image) needs |= SPV_NEED_QUERY_IMG_LOAD;

    /* Find out-of-bounds TXQ OpCompositeExtract sites */
    if ((needs & SPV_NEED_TXQ_EXTRA) && i32_id) {
        for (size_t k = first_fn; k < n_ins; k++) {
            const uint32_t *x = in_words + ins[k].off;
            if ((x[0] & 0xffffu) == OP_COMPOSITE_EXTRACT && ins[k].len == 5 && x[1] == i32_id && x[3] < bound && txq_type[x[3]]) {
                uint32_t t = txq_type[x[3]];
                uint32_t ncomp = 1;
                if (t < bound && type_off[t]) {
                    const uint32_t *tx = in_words + type_off[t];
                    if ((tx[0] & 0xffffu) == OP_TYPE_VECTOR && (tx[0] >> 16) >= 4) ncomp = tx[3];
                }
                if (x[4] >= ncomp) {
                    if (u32vec_push(&txq_bad, (uint32_t)k) < 0) goto cleanup;
                }
            }
        }
    }

    /* Decide dropped capabilities */
    int drop_f64 = has_f64_cap && !has_f64_type;
    int drop_il = has_il_cap && !has_il_op;
    int drop_sg = has_sg_cap && !has_sg_use;
    size_t ndrop = 0;
    if (out_dropped) {
        for (size_t k = 0; k < first_fn; k++) {
            const uint32_t *x = in_words + ins[k].off;
            if ((x[0] & 0xffffu) == OP_CAPABILITY && ins[k].len >= 2) {
                uint32_t c = x[1];
                if ((drop_f64 && c == CAP_FLOAT64) || (drop_il && is_interlock_cap(c)) || (drop_sg && is_subgroup_cap(c))) {
                    int dup = 0;
                    for (size_t j = 0; j < ndrop; j++) if (out_dropped[j] == c) { dup = 1; break; }
                    if (!dup && ndrop < dropped_cap) out_dropped[ndrop++] = c;
                }
            }
        }
    }
    if (out_ndropped) *out_ndropped = ndrop;

    /* Exact output word budget before optional promote_locals (which only shrinks) */
    uint32_t add_tiny = (rsq_sites.len > 0 && !tiny_id) ? 4u : 0u;
    uint32_t add_one = (txq_bad.len > 0 && !one_id) ? 4u : 0u;
    size_t est_cap = in_nwords + add_tiny + add_one + rsq_sites.len * 7u;
    if (out_cap < est_cap) {
        *out_nwords = est_cap;
        rc = -2;
        goto cleanup;
    }

    /* Mark txq_bad lookup for O(1) emit (match Python ID order: tiny, then NMax r's, then one) */
    size_t tbi = 0;
    size_t rsi = 0;
    uint32_t new_bound = bound;
    if (add_tiny) tiny_id = new_bound++;
    uint32_t rsq_id_base = new_bound;
    new_bound += (uint32_t)rsq_sites.len;
    if (add_one) one_id = new_bound++;
    uint32_t n_precise = 0;

    /* Emit into work buffer when we will run promote_locals in C, else straight into out_words. */
    int will_promote = do_promote && (needs & SPV_NEED_PROMOTE) &&
                       !(needs & (SPV_NEED_LOWER_IMG_OFF | SPV_NEED_SIMPLIFY_HELPER | SPV_NEED_HMMA));
    uint32_t *dst = out_words;
    if (will_promote) {
        work = (uint32_t *)malloc(est_cap * sizeof(uint32_t));
        if (!work) goto cleanup;
        dst = work;
    }

    size_t ow = 5;
    memcpy(dst, in_words, 5 * sizeof(uint32_t));
    for (size_t k = 0; k < first_fn; k++) {
        const uint32_t *x = in_words + ins[k].off;
        uint32_t len = ins[k].len;
        uint32_t op = x[0] & 0xffffu;
        if (op == OP_CAPABILITY && len >= 2) {
            uint32_t c = x[1];
            if ((drop_f64 && c == CAP_FLOAT64) || (drop_il && is_interlock_cap(c)) || (drop_sg && is_subgroup_cap(c))) continue;
        } else if (drop_il && op == OP_EXTENSION && len >= 2 && spv_str_eq(x + 1, len - 1, "SPV_EXT_fragment_shader_interlock")) {
            continue;
        } else if (drop_il && op == OP_EXECUTION_MODE && len >= 3 && is_interlock_mode(x[2])) {
            continue;
        }
        memcpy(dst + ow, x, len * sizeof(uint32_t));
        ow += len;
    }
    if (add_tiny) {
        dst[ow++] = (4u << 16) | OP_CONSTANT;
        dst[ow++] = f32_id;
        dst[ow++] = tiny_id;
        dst[ow++] = 0x00800000u;
    }
    if (add_one) {
        dst[ow++] = (4u << 16) | OP_CONSTANT;
        dst[ow++] = i32_id;
        dst[ow++] = one_id;
        dst[ow++] = 1u;
    }

    for (size_t k = first_fn; k < n_ins; k++) {
        const uint32_t *x = in_words + ins[k].off;
        uint32_t len = ins[k].len;
        uint32_t op = x[0] & 0xffffu;

        if (rsi < rsq_sites.len && rsq_sites.data[rsi] == (uint32_t)k) {
            uint32_t r = rsq_id_base + (uint32_t)rsi;
            dst[ow++] = (7u << 16) | OP_EXT_INST;
            dst[ow++] = f32_id;
            dst[ow++] = r;
            dst[ow++] = glsl_id;
            dst[ow++] = GLSL_NMAX;
            dst[ow++] = x[5];
            dst[ow++] = tiny_id;
            dst[ow++] = x[0];
            dst[ow++] = x[1];
            dst[ow++] = x[2];
            dst[ow++] = x[3];
            dst[ow++] = x[4];
            dst[ow++] = r;
            rsi++;
            continue;
        }
        if (tbi < txq_bad.len && txq_bad.data[tbi] == (uint32_t)k) {
            dst[ow++] = (4u << 16) | OP_COPY_OBJECT;
            dst[ow++] = x[1];
            dst[ow++] = x[2];
            dst[ow++] = one_id;
            tbi++;
            continue;
        }
        memcpy(dst + ow, x, len * sizeof(uint32_t));
        if (op == OP_EXT_INST && len >= 5 && x[3] < bound && is_glsl[x[3]]) {
            uint32_t ext = x[4];
            if (ext == GLSL_FMIN || ext == GLSL_FMAX || ext == GLSL_FCLAMP) {
                uint32_t ty = x[1];
                int is_flt = 0;
                if (ty < bound && type_off[ty]) {
                    const uint32_t *tx = in_words + type_off[ty];
                    uint32_t top = tx[0] & 0xffffu;
                    if (top == OP_TYPE_FLOAT) is_flt = 1;
                    else if (top == OP_TYPE_VECTOR && (tx[0] >> 16) >= 3 && tx[2] < bound && type_off[tx[2]]) {
                        const uint32_t *sx = in_words + type_off[tx[2]];
                        if ((sx[0] & 0xffffu) == OP_TYPE_FLOAT) is_flt = 1;
                    }
                }
                if (is_flt) {
                    dst[ow + 4] = (ext == GLSL_FMIN) ? GLSL_NMIN : (ext == GLSL_FMAX ? GLSL_NMAX : GLSL_NCLAMP);
                    n_precise++;
                }
            }
        }
        ow += len;
    }
    dst[3] = new_bound;

    if (will_promote) {
        size_t prom_nw = 0;
        int prc = spv_promote_locals(dst, ow, out_words, out_cap, &prom_nw, NULL, 0, NULL);
        if (prc == 1) {
            *out_nwords = prom_nw;
            needs |= SPV_NEED_PROMOTED_IN_C;
        } else if (prc == 0) {
            memcpy(out_words, dst, ow * sizeof(uint32_t));
            *out_nwords = ow;
            needs |= SPV_NEED_PROMOTED_IN_C;
        } else {
            memcpy(out_words, dst, ow * sizeof(uint32_t));
            *out_nwords = ow;
        }
    } else {
        *out_nwords = ow;
    }

    *out_needs = needs;
    *out_nprecise = n_precise;
    rc = 0;

cleanup:
    free(ins); free(type_off); free(is_deco); free(is_glsl); free(is_sup_name);
    free(is_img_buf_s1); free(is_desc_type); free(is_arr_desc); free(is_ptr_func);
    free(is_ptr_uc_arr); free(txq_type); free(rsq_sites.data); free(txq_bad.data);
    free(work);
    return rc;
}
